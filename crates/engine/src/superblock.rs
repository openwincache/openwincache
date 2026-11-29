//! Alternating A/B superblocks (generation + CRC32C) and cache layout.

use crate::traits::CacheStore;
use parking_lot::Mutex;
use std::io;
use std::sync::Arc;

pub const SB_SIZE: usize = 4096;
pub const SB_MAGIC: &[u8; 8] = b"OWC1SB\0\0";
pub const SB_VERSION: u32 = 1;
pub const FLAG_CLEAN_SHUTDOWN: u32 = 1;
pub const FLAG_WRITE_BACK: u32 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Superblock {
    pub version: u32,
    pub generation: u64,
    pub block_size: u32,
    pub total_read_slots: u64,
    pub sketch_offset: u64,
    pub sketch_size: u64,
    pub journal_offset: u64,
    pub journal_size: u64,
    pub read_pool_offset: u64,
    pub read_pool_size: u64,
    /// Highest journal sequence number known to be durably applied to the HDD.
    pub flushed_seq: u64,
    /// Logical (monotonic) journal offset of the first record with seq > flushed_seq.
    pub journal_head: u64,
    pub store_capacity: u64,
    pub flags: u32,
    /// Stable 64-bit fingerprint of the backing HDD identity (0 = legacy/unspecified).
    pub hdd_fingerprint: u64,
    /// Capacity of the backing HDD in bytes (0 = legacy/unspecified).
    pub hdd_capacity: u64,
}

fn align_up(v: u64, a: u64) -> u64 {
    v.div_ceil(a) * a
}

impl Superblock {
    /// Computes a fresh layout. Returns `None` if the store is too small.
    pub fn layout(capacity: u64, block_size: u32, journal_pct: u8, sketch_size: u64) -> Option<Superblock> {
        let bs = block_size as u64;
        let sketch_offset = 2 * SB_SIZE as u64;
        let sketch_size = align_up(sketch_size, 4096);
        let journal_offset = align_up(sketch_offset + sketch_size, 4096);
        let journal_size = (capacity * journal_pct as u64 / 100) / 4096 * 4096;
        let read_pool_offset = align_up(journal_offset + journal_size, 4096);
        if read_pool_offset + bs * 4 > capacity {
            return None;
        }
        let slots = (capacity - read_pool_offset) / bs;
        Some(Superblock {
            version: SB_VERSION,
            generation: 0,
            block_size,
            total_read_slots: slots,
            sketch_offset,
            sketch_size,
            journal_offset,
            journal_size,
            read_pool_offset,
            read_pool_size: slots * bs,
            flushed_seq: 0,
            journal_head: 0,
            store_capacity: capacity,
            flags: 0,
            hdd_fingerprint: 0,
            hdd_capacity: 0,
        })
    }

    pub fn encode(&self) -> [u8; SB_SIZE] {
        let mut b = [0u8; SB_SIZE];
        b[0..8].copy_from_slice(SB_MAGIC);
        b[8..12].copy_from_slice(&self.version.to_le_bytes());
        b[12..16].copy_from_slice(&self.flags.to_le_bytes());
        b[16..24].copy_from_slice(&self.generation.to_le_bytes());
        b[24..28].copy_from_slice(&self.block_size.to_le_bytes());
        let fields = [
            self.total_read_slots,
            self.sketch_offset,
            self.sketch_size,
            self.journal_offset,
            self.journal_size,
            self.read_pool_offset,
            self.read_pool_size,
            self.flushed_seq,
            self.journal_head,
            self.store_capacity,
            self.hdd_fingerprint,
            self.hdd_capacity,
        ];
        for (i, f) in fields.iter().enumerate() {
            let o = 32 + i * 8;
            b[o..o + 8].copy_from_slice(&f.to_le_bytes());
        }
        let crc = crc32c::crc32c(&b[..SB_SIZE - 4]);
        b[SB_SIZE - 4..].copy_from_slice(&crc.to_le_bytes());
        b
    }

    pub fn decode(b: &[u8]) -> Option<Superblock> {
        if b.len() < SB_SIZE || &b[0..8] != SB_MAGIC {
            return None;
        }
        let crc = u32::from_le_bytes(b[SB_SIZE - 4..SB_SIZE].try_into().ok()?);
        if crc32c::crc32c(&b[..SB_SIZE - 4]) != crc {
            return None;
        }
        let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let sb = Superblock {
            version: u32::from_le_bytes(b[8..12].try_into().unwrap()),
            flags: u32::from_le_bytes(b[12..16].try_into().unwrap()),
            generation: u64_at(16),
            block_size: u32::from_le_bytes(b[24..28].try_into().unwrap()),
            total_read_slots: u64_at(32),
            sketch_offset: u64_at(40),
            sketch_size: u64_at(48),
            journal_offset: u64_at(56),
            journal_size: u64_at(64),
            read_pool_offset: u64_at(72),
            read_pool_size: u64_at(80),
            flushed_seq: u64_at(88),
            journal_head: u64_at(96),
            store_capacity: u64_at(104),
            hdd_fingerprint: u64_at(112),
            hdd_capacity: u64_at(120),
        };
        if sb.version != SB_VERSION {
            return None;
        }
        Some(sb)
    }
}

pub struct SuperblockManager {
    store: Arc<dyn CacheStore>,
    state: Mutex<(u64, u8)>, // (generation, slot of the newest valid superblock)
}

impl SuperblockManager {
    pub fn new(store: Arc<dyn CacheStore>) -> Self {
        SuperblockManager { store, state: Mutex::new((0, 1)) }
    }

    /// Reads A and B, returns the valid one with the highest generation.
    pub fn load(&self) -> io::Result<Option<Superblock>> {
        let mut best: Option<(Superblock, u8)> = None;
        for slot in 0..2u8 {
            let mut buf = vec![0u8; SB_SIZE];
            self.store.read_at(slot as u64 * SB_SIZE as u64, &mut buf)?;
            if let Some(sb) = Superblock::decode(&buf) {
                if best.as_ref().map_or(true, |(b, _)| sb.generation > b.generation) {
                    best = Some((sb, slot));
                }
            }
        }
        match best {
            Some((sb, slot)) => {
                *self.state.lock() = (sb.generation, slot);
                Ok(Some(sb))
            }
            None => Ok(None),
        }
    }

    /// Writes `sb` (generation bumped) to the slot that does NOT hold the newest valid copy, then flushes.
    pub fn write(&self, sb: &mut Superblock) -> io::Result<()> {
        let mut st = self.state.lock();
        let gen = st.0 + 1;
        let slot = if st.1 == 0 { 1 } else { 0 };
        sb.generation = gen;
        self.store.write_at(slot as u64 * SB_SIZE as u64, &sb.encode())?;
        self.store.flush()?;
        *st = (gen, slot);
        Ok(())
    }

    /// Wipes both superblocks (used when reformatting).
    pub fn invalidate(&self) -> io::Result<()> {
        let zero = vec![0u8; SB_SIZE];
        self.store.write_at(0, &zero)?;
        self.store.write_at(SB_SIZE as u64, &zero)?;
        self.store.flush()?;
        *self.state.lock() = (0, 1);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::virtual_dev::{VirtualCacheConfig, VirtualCacheStore};

    fn store() -> Arc<VirtualCacheStore> {
        VirtualCacheStore::new_shared(VirtualCacheConfig { capacity_bytes: 4 << 20, ..Default::default() }).unwrap()
    }

    #[test]
    fn layout_is_aligned_and_fits() {
        let sb = Superblock::layout(4 << 20, 65536, 12, 4096).unwrap();
        assert_eq!(sb.journal_offset % 4096, 0);
        assert_eq!(sb.read_pool_offset % 4096, 0);
        assert!(sb.read_pool_offset + sb.read_pool_size <= 4 << 20);
        assert!(sb.total_read_slots > 0);
        assert!(Superblock::layout(40_000, 65536, 12, 4096).is_none());
    }

    #[test]
    fn ab_alternation_and_highest_generation_wins() {
        let s = store();
        let m = SuperblockManager::new(s.clone());
        assert!(m.load().unwrap().is_none());
        let mut sb = Superblock::layout(4 << 20, 65536, 12, 4096).unwrap();
        m.write(&mut sb).unwrap();
        assert_eq!(sb.generation, 1);
        sb.flushed_seq = 77;
        m.write(&mut sb).unwrap();
        assert_eq!(sb.generation, 2);
        let m2 = SuperblockManager::new(s.clone());
        let l = m2.load().unwrap().unwrap();
        assert_eq!(l.generation, 2);
        assert_eq!(l.flushed_seq, 77);
        // Corrupt the newest (slot 1, since gen 1 went to slot 0 and gen 2 to slot 1): the older one takes over.
        s.write_at(SB_SIZE as u64 + 100, &[0xAB; 8]).unwrap();
        let l = SuperblockManager::new(s.clone()).load().unwrap().unwrap();
        assert_eq!(l.generation, 1);
    }
}
