//! Regression tests for what the Windows initiator does differently from a simple test client:
//! short allocation lengths, I/O split at the advertised transfer size, queued reads, and disks
//! beyond the 2 TiB (32-bit LBA) boundary.

use openwincache_engine::backend::virtual_dev::{
    Backing, VirtualCacheConfig, VirtualCacheStore, VirtualDisk, VirtualDiskConfig,
};
use openwincache_engine::iscsi::{IscsiInitiatorClient, IscsiTargetServer, DEFAULT_TARGET_IQN};
use openwincache_engine::traits::BlockDevice;
use openwincache_engine::{CacheEngine, EngineConfig};
use openwincache_protocol::CacheMode;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

const TIB: u64 = 1 << 40;
const MIB: u64 = 1 << 20;
const BLOCK: u64 = 64 * 1024;

fn sparse_hdd(capacity_bytes: u64, sector_size: u32) -> Arc<VirtualDisk> {
    VirtualDisk::new_shared(VirtualDiskConfig {
        capacity_bytes,
        sector_size,
        backing: Backing::Sparse,
        ..Default::default()
    })
    .unwrap()
}

fn cache(latency_us: u64) -> Arc<VirtualCacheStore> {
    VirtualCacheStore::new_shared(VirtualCacheConfig {
        capacity_bytes: 32 * MIB,
        latency_us,
        ..Default::default()
    })
    .unwrap()
}

struct Rig {
    client: IscsiInitiatorClient,
    srv: IscsiTargetServer,
    engine: Arc<CacheEngine>,
}

impl Rig {
    fn start(hdd: Arc<VirtualDisk>, ssd: Arc<VirtualCacheStore>, cache_mode: CacheMode) -> Self {
        let engine = CacheEngine::new(hdd, ssd, EngineConfig { cache_mode, ..Default::default() }).unwrap();
        let srv = IscsiTargetServer::start(
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            DEFAULT_TARGET_IQN,
            engine.clone(),
        )
        .unwrap();
        let client = IscsiInitiatorClient::connect(srv.local_addr(), DEFAULT_TARGET_IQN).unwrap();
        Rig { client, srv, engine }
    }

    fn stop(self) {
        self.client.logout().unwrap();
        self.srv.shutdown();
        self.engine.shutdown().unwrap();
    }
}

/// Windows probes with short allocation lengths first. Returning more than was asked for is flagged
/// as a residual overflow, which made disks larger than 2 TiB unusable (fixed in v0.7.2).
#[test]
fn control_commands_never_exceed_the_allocation_length() {
    let mut rig = Rig::start(sparse_hdd(5 * TIB, 512), cache(0), CacheMode::WriteThrough);
    for alloc in [0u8, 1, 4, 8, 12, 18, 20, 32, 36, 64, 192, 255] {
        let mut cases: Vec<(&str, [u8; 16])> = Vec::new();
        let mut add = |name, head: &[u8], alloc_at: usize| {
            let mut cdb = [0u8; 16];
            cdb[..head.len()].copy_from_slice(head);
            cdb[alloc_at] = alloc;
            cases.push((name, cdb));
        };
        add("REQUEST SENSE", &[0x03], 4);
        add("INQUIRY", &[0x12], 4);
        for page in [0x00, 0x80, 0x83, 0xB0, 0xB2] {
            add("INQUIRY VPD", &[0x12, 0x01, page], 4);
        }
        add("MODE SENSE (6)", &[0x1A, 0, 0x08], 4);
        add("MODE SENSE (10)", &[0x5A, 0, 0x08], 8);
        add("READ CAPACITY (16)", &[0x9E, 0x10], 13);
        add("REPORT LUNS", &[0xA0], 9);
        for (name, cdb) in cases {
            let data = rig
                .client
                .control_in(cdb, alloc as u32)
                .unwrap_or_else(|e| panic!("{name} page {:#04x} with allocation length {alloc}: {e}", cdb[2]));
            // Allocation length 0 is valid and means "return no data".
            assert_eq!(data.is_empty(), alloc == 0, "{name} alloc {alloc}: {} bytes", data.len());
            assert!(data.len() <= alloc as usize, "{name} alloc {alloc}: {} bytes", data.len());
        }
    }

    // A 12-byte READ CAPACITY (16) must still carry the full 64-bit last LBA and the sector size.
    let mut cdb = [0u8; 16];
    cdb[0] = 0x9E;
    cdb[1] = 0x10;
    cdb[13] = 12;
    let d = rig.client.control_in(cdb, 12).unwrap();
    assert_eq!(u64::from_be_bytes(d[0..8].try_into().unwrap()), 5 * TIB / 512 - 1);
    assert_eq!(u32::from_be_bytes(d[8..12].try_into().unwrap()), 512);
    rig.stop();
}

/// Windows splits large reads at the advertised optimal transfer length. Advertising the 64 KiB cache
/// block size turned every 1 MiB read into 16 commands (fixed in v0.8.0).
#[test]
fn sequential_reads_are_not_split_into_small_commands() {
    for sector in [512u32, 4096] {
        let hdd = sparse_hdd(5 * TIB, sector);
        let mut rig = Rig::start(hdd.clone(), cache(0), CacheMode::WriteThrough);
        let vpd = rig.client.inquiry_vpd(0xB0).unwrap();
        let max = u32::from_be_bytes(vpd[8..12].try_into().unwrap());
        let optimal = u32::from_be_bytes(vpd[12..16].try_into().unwrap());
        assert_eq!(max as u64 * sector as u64, MIB, "max transfer length, {sector}-byte sectors");
        assert_eq!(optimal, max, "optimal transfer length must equal the maximum, {sector}-byte sectors");

        // Cold 8 MiB sequential read, split the way Windows would: one HDD read per command.
        let before = hdd.stats().reads();
        let start = 3 * TIB / sector as u64;
        for i in 0..8 {
            rig.client.read_blocks(start + i * optimal as u64, optimal, sector).unwrap();
        }
        let hdd_reads = hdd.stats().reads() - before;
        assert!(hdd_reads <= 8, "8 MiB sequential read took {hdd_reads} HDD reads");
        rig.stop();
    }
}

/// Reads queued on one connection must be served in parallel instead of one at a time.
/// Checks the peak number of overlapping SSD reads, so a slow test machine cannot make it flaky.
#[test]
fn queued_cache_hits_are_served_in_parallel() {
    const READS: u64 = 16;
    let hdd = sparse_hdd(5 * TIB, 512);
    let ssd = cache(20_000);
    let mut rig = Rig::start(hdd.clone(), ssd.clone(), CacheMode::WriteThrough);

    // Spaced apart so neither the engine nor the SSD can merge them into one read.
    let offsets: Vec<u64> = (0..READS).map(|i| 3 * TIB + i * 4 * BLOCK).collect();
    let pattern = |i: usize| vec![i as u8 + 1; BLOCK as usize];
    for (i, &off) in offsets.iter().enumerate() {
        hdd.write_at(off, &pattern(i)).unwrap();
    }
    let mut buf = vec![0u8; BLOCK as usize];
    for _ in 0..3 {
        for &off in &offsets {
            rig.engine.read(off, &mut buf).unwrap();
        }
        assert!(rig.engine.wait_promotions_idle(Duration::from_secs(20)));
    }

    let hdd_reads = hdd.stats().reads();
    let reads: Vec<(u64, u32)> = offsets.iter().map(|o| (o / 512, (BLOCK / 512) as u32)).collect();
    let peak_before = ssd.stats().peak_inflight_reads();
    assert!(peak_before <= 2, "warm-up must not overlap reads itself (peak {peak_before})");
    let got = rig.client.read_blocks_queued(&reads, 512).unwrap();
    for (i, data) in got.iter().enumerate() {
        assert!(*data == pattern(i), "wrong data for queued read {i}");
    }
    assert_eq!(hdd.stats().reads(), hdd_reads, "all queued reads must be cache hits");
    let peak = ssd.stats().peak_inflight_reads();
    assert!(peak >= 4, "queued reads are served one at a time (peak overlap {peak})");
    rig.stop();
}

/// Data written around the 2 TiB boundary and at the end of the disk must land at the right place,
/// be served from cache correctly, and survive an engine restart.
fn large_disk_roundtrip(capacity: u64, sector: u32, mode: CacheMode) {
    let hdd = sparse_hdd(capacity, sector);
    let ssd = cache(0);
    // Offset 0 and 2 TiB alias each other if an LBA is ever truncated to 32 bits.
    let offsets = [0, MIB, 2 * TIB - BLOCK, 2 * TIB, 2 * TIB + MIB, capacity - BLOCK];
    let pattern = |i: usize| -> Vec<u8> { (0..BLOCK as usize).map(|b| (b / 512 + i * 37 + 1) as u8).collect() };
    let blocks = BLOCK as u32 / sector;

    let mut rig = Rig::start(hdd.clone(), ssd.clone(), mode);
    assert_eq!(rig.client.read_capacity().unwrap(), (capacity / sector as u64, sector));
    let (cap10, sector10) = rig.client.read_capacity_10().unwrap();
    assert_eq!((cap10, sector10), ((capacity / sector as u64).min(1 << 32), sector));
    for (i, off) in offsets.iter().enumerate() {
        rig.client.write_blocks(off / sector as u64, &pattern(i), sector, false).unwrap();
    }
    for pass in 0..3 {
        for (i, off) in offsets.iter().enumerate() {
            let got = rig.client.read_blocks(off / sector as u64, blocks, sector).unwrap();
            assert!(got == pattern(i), "pass {pass}: wrong data at offset {off}");
        }
        assert!(rig.engine.wait_promotions_idle(Duration::from_secs(10)));
    }
    let past_end = rig.client.read_blocks(capacity / sector as u64, 1, sector);
    assert!(past_end.is_err(), "reading past the end of the disk must fail");
    rig.stop();

    for (i, &off) in offsets.iter().enumerate() {
        let mut raw = vec![0u8; BLOCK as usize];
        hdd.read_at(off, &mut raw).unwrap();
        assert!(raw == pattern(i), "wrong data on the HDD at offset {off}");
    }
    let mut rig = Rig::start(hdd, ssd, mode);
    for (i, off) in offsets.iter().enumerate() {
        let got = rig.client.read_blocks(off / sector as u64, blocks, sector).unwrap();
        assert!(got == pattern(i), "after restart: wrong data at offset {off}");
    }
    rig.stop();
}

#[test]
fn disk_5tib_512e_write_through() {
    large_disk_roundtrip(5 * TIB, 512, CacheMode::WriteThrough);
}

#[test]
fn disk_5tib_512e_write_back() {
    large_disk_roundtrip(5 * TIB, 512, CacheMode::WriteBack);
}

#[test]
fn disk_20tib_4kn_write_through() {
    large_disk_roundtrip(20 * TIB, 4096, CacheMode::WriteThrough);
}

#[test]
fn disk_20tib_4kn_write_back() {
    large_disk_roundtrip(20 * TIB, 4096, CacheMode::WriteBack);
}
