//! Power-loss behaviour of the persistent read cache: keep what is provably safe, never serve
//! anything that differs from the HDD.

use openwincache_engine::backend::virtual_dev::{
    Backing, VirtualCacheConfig, VirtualCacheStore, VirtualDisk, VirtualDiskConfig,
};
use openwincache_engine::backend::windows_disk::CacheFileStore;
use openwincache_engine::sketch::FrequencySketch;
use openwincache_engine::superblock::{SuperblockManager, IDX_FLAG_CRASH_SAFE};
use openwincache_engine::{BlockDevice, CacheEngine, CacheStore, EngineConfig, IndexReloadReason};
use openwincache_protocol::{CacheMode, EnginePolicy};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const BS: u64 = 65536;
const MIB: u64 = 1 << 20;

fn devices(hdd_mb: u64, ssd_mb: u64) -> (Arc<VirtualDisk>, Arc<VirtualCacheStore>) {
    let hdd = VirtualDisk::new_shared(VirtualDiskConfig {
        capacity_bytes: hdd_mb * MIB,
        backing: Backing::Memory,
        volatile_write_cache: true,
        ..Default::default()
    })
    .unwrap();
    let ssd = VirtualCacheStore::new_shared(VirtualCacheConfig {
        capacity_bytes: ssd_mb * MIB,
        backing: Backing::Memory,
        volatile_write_cache: true,
        ..Default::default()
    })
    .unwrap();
    for b in 0..hdd_mb * MIB / BS {
        hdd.write_at(b * BS, &block(b, 0)).unwrap();
    }
    hdd.flush().unwrap();
    (hdd, ssd)
}

/// Block content that identifies both the block and the write that produced it.
fn block(b: u64, gen: u64) -> Vec<u8> {
    sectors(b * (BS / 512), BS / 512, gen)
}

fn sectors(first: u64, count: u64, gen: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(count as usize * 512);
    (first..first + count).for_each(|lba| out.extend_from_slice(&sector(lba, gen)));
    out
}

fn sector(lba: u64, gen: u64) -> [u8; 512] {
    let mut s = [(lba ^ gen) as u8; 512];
    s[..8].copy_from_slice(&lba.to_le_bytes());
    s[8..16].copy_from_slice(&gen.to_le_bytes());
    s
}

fn config(mode: CacheMode) -> EngineConfig {
    EngineConfig {
        cache_mode: mode,
        policy: EnginePolicy { defer_write_secs: 0, ..EnginePolicy::default() },
        fg_idle_gap: Duration::ZERO,
        checkpoint_interval: Duration::ZERO,
        ..Default::default()
    }
}

fn open(hdd: &Arc<VirtualDisk>, ssd: Arc<dyn CacheStore>, mode: CacheMode) -> Arc<CacheEngine> {
    CacheEngine::new(hdd.clone(), ssd, config(mode)).unwrap()
}

fn read_block(eng: &CacheEngine, b: u64) -> Vec<u8> {
    let mut buf = vec![0u8; BS as usize];
    eng.read(b * BS, &mut buf).unwrap();
    buf
}

fn warm(eng: &CacheEngine, blocks: std::ops::Range<u64>) {
    for _ in 0..3 {
        for b in blocks.clone() {
            read_block(eng, b);
            assert!(eng.wait_promotions_idle(Duration::from_secs(10)));
        }
    }
}

fn cached_blocks(eng: &CacheEngine) -> u64 {
    eng.telemetry().cache_used_bytes / BS
}

/// Cuts power to both devices at once, discarding a random part of whatever was not flushed.
fn cut_power(eng: Arc<CacheEngine>, hdd: &VirtualDisk, ssd: &VirtualCacheStore, seed: u64) {
    hdd.faults().crash_now();
    ssd.faults().crash_now();
    // The promoter briefly holds a reference; the old engine must be gone before power returns.
    while !eng.wait_promotions_idle(Duration::from_secs(10)) || Arc::strong_count(&eng) > 1 {
        std::thread::yield_now();
    }
    drop(eng);
    hdd.drop_unflushed_and_reset(seed);
    ssd.drop_unflushed_and_reset(seed ^ 0x5555);
}

#[test]
fn a_write_only_costs_the_blocks_in_its_region() {
    for mode in [CacheMode::WriteThrough, CacheMode::WriteBack] {
        let (hdd, ssd) = devices(32, 32);
        let eng = open(&hdd, ssd.clone(), mode);
        warm(&eng, 0..200);
        eng.shutdown().unwrap();
        drop(eng);

        // One sector in the third 1 MiB region (blocks 32..48), then the power goes out.
        let eng = open(&hdd, ssd.clone(), mode);
        assert_eq!(cached_blocks(&eng), 200);
        let mut expected = block(40, 0);
        expected[..512].copy_from_slice(&sector(40 * 128, 7));
        eng.write(40 * BS, &sector(40 * 128, 7), true).unwrap();
        eng.flush_all_dirty().unwrap();
        cut_power(eng, &hdd, &ssd, 1);

        let eng = open(&hdd, ssd.clone(), mode);
        assert!(!eng.was_clean_start());
        assert_eq!(eng.index_reload_reason(), IndexReloadReason::Reloaded, "{mode:?}");
        assert_eq!((cached_blocks(&eng), eng.crash_dropped_blocks()), (184, 16), "{mode:?}");
        assert!(read_block(&eng, 40) == expected);
        assert!(read_block(&eng, 41) == block(41, 0));
        let reads = hdd.stats().reads();
        assert!(read_block(&eng, 100) == block(100, 0));
        assert_eq!(hdd.stats().reads(), reads, "blocks outside the region are served from the SSD");

        // The dropped blocks stay dropped across a second power loss before any new checkpoint.
        cut_power(eng, &hdd, &ssd, 2);
        let eng = open(&hdd, ssd.clone(), mode);
        assert_eq!(cached_blocks(&eng), 184);
        assert!(read_block(&eng, 40) == expected);
        eng.shutdown().unwrap();
    }
}

#[test]
fn write_back_data_still_in_the_journal_keeps_the_cache() {
    let (hdd, ssd) = devices(32, 32);
    let eng = open(&hdd, ssd.clone(), CacheMode::WriteBack);
    warm(&eng, 0..200);
    eng.pause_flusher(true);
    eng.write(40 * BS + 4096, &[0xAB; 4096], true).unwrap();
    // Pending writes no longer prevent a checkpoint.
    assert!(eng.checkpoint_read_index().unwrap());
    cut_power(eng, &hdd, &ssd, 3);

    let eng = open(&hdd, ssd.clone(), CacheMode::WriteBack);
    assert!(eng.was_index_reloaded());
    assert!(cached_blocks(&eng) >= 198);
    let mut expected = block(40, 0);
    expected[4096..8192].fill(0xAB);
    assert!(read_block(&eng, 40) == expected, "recovered write is applied");
    eng.flush_all_dirty().unwrap();
    assert!(read_block(&eng, 40) == expected);
    eng.shutdown().unwrap();
}

#[test]
fn reused_cache_slots_are_detected_by_checksum() {
    let (hdd, ssd) = devices(32, 4);
    let eng = open(&hdd, ssd.clone(), CacheMode::WriteThrough);
    warm(&eng, 0..30);
    assert!(eng.checkpoint_read_index().unwrap());
    warm(&eng, 100..300); // Evicts blocks 0..30 and reuses their slots, without a single HDD write.
    drop(eng);

    // Partial, whole-block and multi-block reads all verify before using restored data.
    let eng = open(&hdd, ssd.clone(), CacheMode::WriteThrough);
    assert!(eng.was_index_reloaded());
    let mut small = [0u8; 512];
    eng.read(3 * BS + 1024, &mut small).unwrap();
    assert!(small == sector(3 * 128 + 2, 0));
    assert!(read_block(&eng, 4) == block(4, 0));
    let mut run = vec![0u8; 20 * BS as usize - 8192];
    eng.read(5 * BS + 4096, &mut run).unwrap();
    let expected: Vec<u8> = (5..25).flat_map(|b| block(b, 0)).collect();
    assert!(run[..] == expected[4096..4096 + run.len()]);
    assert!(eng.checksum_rejects() > 0);
    eng.shutdown().unwrap();
}

#[test]
fn a_checkpoint_never_makes_the_cache_newer_than_the_hdd() {
    for seed in 0..8 {
        let (hdd, ssd) = devices(8, 8);
        let eng = open(&hdd, ssd.clone(), CacheMode::WriteThrough);
        // Acknowledged but still in the HDD's own write cache when the block is cached and saved.
        eng.write(6 * BS, &block(6, 1), false).unwrap();
        warm(&eng, 6..7);
        assert!(eng.checkpoint_read_index().unwrap());
        cut_power(eng, &hdd, &ssd, seed);
        let eng = open(&hdd, ssd.clone(), CacheMode::WriteThrough);
        let mut disk = vec![0u8; BS as usize];
        hdd.read_at(6 * BS, &mut disk).unwrap();
        assert!(eng.was_index_reloaded());
        assert!(read_block(&eng, 6) == disk, "seed {seed}");
    }
}

#[test]
fn restored_blocks_are_verified_once_then_read_partially() {
    let (hdd, ssd) = devices(8, 8);
    let eng = open(&hdd, ssd.clone(), CacheMode::WriteThrough);
    warm(&eng, 0..8);
    eng.shutdown().unwrap();
    let eng = open(&hdd, ssd.clone(), CacheMode::WriteThrough);
    let mut small = [0u8; 4096];
    let mut cost = || {
        let before = ssd.stats().bytes_read();
        eng.read(2 * BS + 8192, &mut small).unwrap();
        ssd.stats().bytes_read() - before
    };
    assert_eq!((cost(), cost()), (BS, 4096));
    assert_eq!(eng.checksum_rejects(), 0);
}

#[test]
fn cache_file_survives_an_abrupt_stop() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.owc");
    let (hdd, _) = devices(32, 4);
    let store = || -> Arc<dyn CacheStore> { Arc::new(CacheFileStore::open(&path, 32 * MIB, 0, false).unwrap()) };
    let eng = open(&hdd, store(), CacheMode::WriteThrough);
    warm(&eng, 0..100);
    assert!(eng.checkpoint_read_index().unwrap());
    eng.write(20 * BS, &block(20, 5), true).unwrap();
    drop(eng);

    let eng = open(&hdd, store(), CacheMode::WriteThrough);
    assert_eq!((cached_blocks(&eng), eng.crash_dropped_blocks()), (84, 16));
    for b in 0..100 {
        assert!(read_block(&eng, b) == block(b, if b == 20 { 5 } else { 0 }), "block {b}");
    }
    assert_eq!(eng.checksum_rejects(), 0);
    eng.shutdown().unwrap();
}

#[test]
fn access_frequencies_survive_a_power_loss_and_a_damaged_copy_is_ignored() {
    let (hdd, ssd) = devices(32, 32);
    let saved_frequencies = || {
        let sb = SuperblockManager::new(ssd.clone()).load().unwrap().unwrap();
        let mut raw = vec![0u8; sb.sketch_size as usize];
        ssd.read_at(sb.sketch_offset, &mut raw).unwrap();
        let width = FrequencySketch::with_byte_budget((32 * MIB as usize / 512).clamp(4096, 512 * 1024)).width();
        let sketch = FrequencySketch::from_bytes(&raw, width).expect("saved sketch is valid");
        (sb.sketch_offset, (0..100).map(|b| sketch.estimate(b)).collect::<Vec<_>>())
    };
    let eng = open(&hdd, ssd.clone(), CacheMode::WriteThrough);
    warm(&eng, 0..100);
    assert!(eng.checkpoint_read_index().unwrap());
    cut_power(eng, &hdd, &ssd, 7);
    let (offset, before) = saved_frequencies();
    assert!(before.iter().all(|&f| f >= 3), "{before:?}");

    // The engine rewrites what it loaded, so equal counts prove they were restored.
    let eng = open(&hdd, ssd.clone(), CacheMode::WriteThrough);
    assert!(!eng.was_clean_start());
    eng.shutdown().unwrap();
    drop(eng);
    assert_eq!(saved_frequencies().1, before);

    // Power lost while the sketch was being overwritten: counting restarts, the cache is unaffected.
    ssd.write_at(offset + 4096, &[0x5A; 4096]).unwrap();
    ssd.flush().unwrap();
    let eng = open(&hdd, ssd.clone(), CacheMode::WriteThrough);
    assert_eq!(cached_blocks(&eng), 100);
    assert!((0..100).all(|b| read_block(&eng, b) == block(b, 0)));
    eng.shutdown().unwrap();
    assert!(saved_frequencies().1.iter().all(|&f| f < 3));
}

#[test]
fn superblocks_without_region_map_follow_the_old_rules() {
    for (clean, crash_safe, reloaded) in [(true, true, true), (false, true, true), (false, false, false)] {
        let (hdd, ssd) = devices(8, 8);
        let eng = open(&hdd, ssd.clone(), CacheMode::WriteThrough);
        warm(&eng, 0..20);
        eng.shutdown().unwrap();
        // Rewrite the superblock the way an older release would.
        let mgr = SuperblockManager::new(ssd.clone());
        let mut sb = mgr.load().unwrap().unwrap();
        assert!(sb.region_map.take().is_some());
        if !clean {
            sb.flags = 0;
        }
        if !crash_safe {
            sb.index_flags &= !IDX_FLAG_CRASH_SAFE;
        }
        mgr.write(&mut sb).unwrap();
        let eng = open(&hdd, ssd.clone(), CacheMode::WriteThrough);
        assert_eq!(eng.was_index_reloaded(), reloaded, "clean={clean} crash_safe={crash_safe}");
        eng.shutdown().unwrap();
    }
}

#[test]
fn bounded_shutdown_keeps_pending_writes_and_the_cache() {
    let (hdd, ssd) = devices(32, 32);
    let eng = open(&hdd, ssd.clone(), CacheMode::WriteBack);
    warm(&eng, 0..100);
    eng.pause_flusher(true);
    eng.write(150 * BS, &block(150, 9), false).unwrap();
    eng.shutdown_within(Some(Duration::ZERO)).unwrap();
    assert!(eng.telemetry().dirty_bytes > 0);
    cut_power(eng, &hdd, &ssd, 4); // Everything promised to the user is durable by now.

    let eng = open(&hdd, ssd.clone(), CacheMode::WriteBack);
    assert!(eng.was_clean_start() && eng.was_index_reloaded());
    assert_eq!(cached_blocks(&eng), 100);
    assert!(read_block(&eng, 150) == block(150, 9));
    eng.shutdown().unwrap();
    assert!(hdd.snapshot_committed()[150 * BS as usize..151 * BS as usize] == block(150, 9));
}

#[test]
fn pending_writes_survive_resizing_and_mode_changes_after_a_crash() {
    let leave_dirty = || {
        let (hdd, ssd) = devices(16, 16);
        let eng = open(&hdd, ssd.clone(), CacheMode::WriteBack);
        warm(&eng, 0..8);
        eng.checkpoint_read_index().unwrap();
        eng.pause_flusher(true);
        eng.write(5 * BS, &block(5, 3), true).unwrap();
        cut_power(eng, &hdd, &ssd, 5);
        (hdd, ssd)
    };
    // Different block size: the store is reformatted.
    let (hdd, ssd) = leave_dirty();
    let mut cfg = config(CacheMode::WriteBack);
    cfg.policy.block_size_kb = 32;
    let eng = CacheEngine::new(hdd.clone(), ssd, cfg).unwrap();
    assert!(read_block(&eng, 5) == block(5, 3));
    eng.shutdown().unwrap();

    // Write-through must not start with old records that would hide newer writes.
    let (hdd, ssd) = leave_dirty();
    let eng = open(&hdd, ssd, CacheMode::WriteThrough);
    assert!(read_block(&eng, 5) == block(5, 3));
    eng.write(5 * BS, &block(5, 4), false).unwrap();
    assert!(read_block(&eng, 5) == block(5, 4));
    eng.shutdown().unwrap();
}

#[test]
fn background_checkpoints_succeed_under_constant_load() {
    let (hdd, ssd) = devices(32, 32);
    let cfg = EngineConfig { checkpoint_interval: Duration::from_millis(50), ..config(CacheMode::WriteThrough) };
    let eng = CacheEngine::new(hdd.clone(), ssd.clone(), cfg).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let saved = || SuperblockManager::new(ssd.clone()).load().unwrap().unwrap().index_generation;
    let mut i = 0u64;
    while saved() < 3 {
        assert!(Instant::now() < deadline, "no checkpoint completed while the disk was busy");
        read_block(&eng, i % 200);
        // Blocks 0..96 are only read: regions written after the last checkpoint are dropped on
        // reload, so writing everywhere could leave nothing to restore.
        eng.write((96 + i * 7 % 204) * BS, &sector(i, i), false).unwrap();
        i += 1;
    }
    cut_power(eng, &hdd, &ssd, 6);
    assert!(open(&hdd, ssd, CacheMode::WriteThrough).was_index_reloaded());
}

/// Random concurrent I/O and checkpoints, cut off at a random moment. After every power loss the cache
/// must agree with the HDD byte for byte, and no write confirmed as durable may be missing.
fn fuzz(mode: CacheMode, seed: u64) {
    const WRITERS: u64 = 3;
    const ROUNDS: u64 = 40;
    let (hdd, ssd) = devices(16, 4);
    let blocks = 16 * MIB / BS;
    let durable: Vec<AtomicU64> = (0..16 * MIB / 512).map(|_| AtomicU64::new(0)).collect();
    let next_gen = AtomicU64::new(1);
    let mut rng = StdRng::seed_from_u64(seed);
    let (mut reloads, mut kept, mut rejects) = (0, 0, 0);

    for round in 0..ROUNDS {
        let eng = open(&hdd, ssd.clone(), mode);
        reloads += eng.was_index_reloaded() as u64;
        kept += cached_blocks(&eng);

        // What the user sees right after the crash must equal the HDD once pending writes are applied.
        let seen: Vec<Vec<u8>> = (0..blocks).map(|b| read_block(&eng, b)).collect();
        rejects += eng.checksum_rejects();
        eng.flush_all_dirty().unwrap();
        for (b, seen) in seen.iter().enumerate() {
            let mut disk = vec![0u8; BS as usize];
            hdd.read_at(b as u64 * BS, &mut disk).unwrap();
            assert!(*seen == disk, "{mode:?} seed {seed} round {round}: block {b} differs from the HDD");
            assert!(read_block(&eng, b as u64) == disk, "{mode:?} seed {seed} round {round}: block {b} after flush");
            for (i, s) in disk.chunks(512).enumerate() {
                let lba = b * 128 + i;
                let gen = u64::from_le_bytes(s[8..16].try_into().unwrap());
                assert!(s == sector(lba as u64, gen), "torn sector {lba}");
                let want = durable[lba].load(Ordering::SeqCst);
                assert!(gen >= want, "{mode:?} seed {seed} round {round}: lost durable write at LBA {lba}");
            }
        }

        // Writes stay in a few regions so there is always something worth keeping.
        let first_region = rng.gen_range(0..12u64);
        // Counted in completed work rather than time, so a busy machine still covers every case.
        let (want_writes, want_checkpoints) = (rng.gen_range(0..60), rng.gen_range(0..4));
        let (writes, checkpoints) = (&AtomicU64::new(0), &AtomicU64::new(0));
        std::thread::scope(|s| {
            for w in 0..WRITERS {
                let (eng, durable, next_gen) = (&eng, &durable, &next_gen);
                let mut rng = StdRng::seed_from_u64(seed ^ (round << 16) ^ w);
                s.spawn(move || loop {
                    // Each writer owns its blocks, so generations per sector only ever grow.
                    let b = (first_region * 16 + rng.gen_range(0..64u64)) / WRITERS * WRITERS + w;
                    let b = b.min(blocks - WRITERS + w);
                    let first = b * 128 + rng.gen_range(0..128u64);
                    let count = rng.gen_range(1..=128u64).min((b + 1) * 128 - first);
                    let gen = next_gen.fetch_add(1, Ordering::SeqCst);
                    let data = sectors(first, count, gen);
                    let fua = rng.gen_bool(0.3);
                    if eng.write(first * 512, &data, fua).is_err() {
                        return;
                    }
                    writes.fetch_add(1, Ordering::SeqCst);
                    if fua {
                        (first..first + count).for_each(|l| durable[l as usize].store(gen, Ordering::SeqCst));
                    }
                });
            }
            for r in 0..2u64 {
                let eng = &eng;
                let mut rng = StdRng::seed_from_u64(seed ^ (round << 16) ^ (100 + r));
                s.spawn(move || {
                    let hot = rng.gen_range(0..blocks - 40);
                    let mut buf = vec![0u8; 4 * BS as usize];
                    loop {
                        let b = if rng.gen_bool(0.8) { hot + rng.gen_range(0..36) } else { rng.gen_range(0..blocks - 4) };
                        let len = rng.gen_range(1..=buf.len() / 512) * 512;
                        if eng.read(b * BS, &mut buf[..len]).is_err() {
                            return;
                        }
                    }
                });
            }
            let ckpt = &eng;
            let (ssd_faults, mut ckpt_rng) = (ssd.faults(), StdRng::seed_from_u64(seed ^ round));
            s.spawn(move || {
                // An empty cache has nothing to save and never notices the dead device by itself.
                while !ssd_faults.is_crashed() {
                    if let Ok(true) = ckpt.checkpoint_read_index() {
                        checkpoints.fetch_add(1, Ordering::SeqCst);
                    }
                    std::thread::sleep(Duration::from_millis(ckpt_rng.gen_range(0..4)));
                }
            });
            let deadline = Instant::now() + Duration::from_secs(20);
            while writes.load(Ordering::SeqCst) < want_writes || checkpoints.load(Ordering::SeqCst) < want_checkpoints {
                assert!(Instant::now() < deadline, "no progress");
                std::thread::yield_now();
            }
            hdd.faults().crash_now();
            ssd.faults().crash_now();
        });
        cut_power(eng, &hdd, &ssd, rng.gen());
    }
    println!("{mode:?} seed {seed}: {reloads}/{ROUNDS} reloads, {kept} blocks kept, {rejects} rejected");
    assert!(reloads > ROUNDS / 2 && kept > ROUNDS, "the interesting paths were not exercised");
}

#[test]
fn fuzz_write_through_a() {
    fuzz(CacheMode::WriteThrough, 11);
}
#[test]
fn fuzz_write_through_b() {
    fuzz(CacheMode::WriteThrough, 12);
}
#[test]
fn fuzz_write_through_c() {
    fuzz(CacheMode::WriteThrough, 13);
}
#[test]
fn fuzz_write_back_a() {
    fuzz(CacheMode::WriteBack, 21);
}
#[test]
fn fuzz_write_back_b() {
    fuzz(CacheMode::WriteBack, 22);
}
#[test]
fn fuzz_write_back_c() {
    fuzz(CacheMode::WriteBack, 23);
}
