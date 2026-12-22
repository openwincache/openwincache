//! Changed-region tracking for the persisted read-cache index.
//!
//! The HDD is divided into fixed-size regions. Before the first HDD write to a region after an index
//! checkpoint, that region's bit is made durable inside the superblock ([`RegionMap`]). After a power
//! loss, only cached blocks in marked regions may differ from the HDD, so only those are dropped and
//! the rest of the read cache is kept.
//!
//! ## Rules this module enforces
//! - **Mark before write:** [`RegionTracker::begin_hdd_write`] returns only once every touched region
//!   is durable, and its guard must live until the write finished *and* the read cache was invalidated.
//! - **Checkpoints never lose a mark:** [`RegionTracker::start_epoch`] clears the in-memory map and then
//!   waits for writes that began earlier, without blocking new ones. Everything written from then on is
//!   recorded in the new map, which [`RegionTracker::commit_index`] publishes in the same superblock
//!   write as the new index.

use crate::superblock::{RegionMap, Superblock, SuperblockManager, REGION_MAP_MAX_BITS};
use parking_lot::Mutex;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MIB: u64 = 1024 * 1024;

/// Region size for an HDD of `hdd_capacity` bytes: the smallest whole number of MiB whose map fits
/// in the superblock (1 TB -> 32 MiB, 4 TB -> 126 MiB).
pub fn region_bytes_for(hdd_capacity: u64) -> u64 {
    hdd_capacity.div_ceil(REGION_MAP_MAX_BITS).div_ceil(MIB).max(1) * MIB
}

pub struct RegionTracker {
    region_bytes: u64,
    region_count: u64,
    hdd_capacity: u64,
    /// Regions written since the last `start_epoch`.
    current: Vec<AtomicU64>,
    /// Regions that need no further superblock write before the HDD may be modified.
    durable: Vec<AtomicU64>,
    /// `false` while `commit_index` swaps maps, sending every writer through the locked slow path.
    fast_path: AtomicBool,
    epoch: AtomicU64,
    in_flight: [AtomicU64; 2],
    hdd_writes: AtomicU64,
    sample_epoch: AtomicU64,
    sb_state: Arc<Mutex<Superblock>>,
    sb_mgr: Arc<SuperblockManager>,
}

/// Held for the duration of an HDD write and the read-cache invalidation that follows it.
pub struct HddWriteGuard<'a> {
    tracker: &'a RegionTracker,
    parity: usize,
    touches_sample: bool,
}

impl Drop for HddWriteGuard<'_> {
    fn drop(&mut self) {
        if self.touches_sample {
            // Bumped before and after the write so a hash sampled mid-write is never cached.
            self.tracker.sample_epoch.fetch_add(1, SeqCst);
        }
        self.tracker.in_flight[self.parity].fetch_sub(1, SeqCst);
    }
}

impl RegionTracker {
    /// `sb_state` must already hold the superblock this session runs with.
    pub fn new(hdd_capacity: u64, sb_state: Arc<Mutex<Superblock>>, sb_mgr: Arc<SuperblockManager>) -> Self {
        let region_bytes = region_bytes_for(hdd_capacity);
        let region_count = hdd_capacity.div_ceil(region_bytes);
        let words = region_count.div_ceil(64) as usize;
        // Without a persisted index nothing can go stale, so no region needs marking.
        let durable = match &sb_state.lock().region_map {
            Some(m) => m.bits.iter().map(|&w| AtomicU64::new(w)).collect(),
            None => (0..words).map(|_| AtomicU64::new(u64::MAX)).collect(),
        };
        RegionTracker {
            region_bytes,
            region_count,
            hdd_capacity,
            current: (0..words).map(|_| AtomicU64::new(0)).collect(),
            durable,
            fast_path: AtomicBool::new(true),
            epoch: AtomicU64::new(0),
            in_flight: [AtomicU64::new(0), AtomicU64::new(0)],
            hdd_writes: AtomicU64::new(0),
            sample_epoch: AtomicU64::new(0),
            sb_state,
            sb_mgr,
        }
    }

    /// An empty map for index `index_generation` on an HDD of `hdd_capacity` bytes.
    pub fn empty_map(hdd_capacity: u64, index_generation: u64) -> RegionMap {
        let region_bytes = region_bytes_for(hdd_capacity);
        RegionMap {
            index_generation,
            region_bytes,
            bits: vec![0; hdd_capacity.div_ceil(region_bytes).div_ceil(64) as usize],
        }
    }

    /// Number of HDD writes started so far (write-through writes and journal flush batches).
    pub fn hdd_writes(&self) -> u64 {
        self.hdd_writes.load(SeqCst)
    }

    /// Changes whenever a write touches the HDD areas sampled for the state hash.
    pub fn sample_epoch(&self) -> u64 {
        self.sample_epoch.load(SeqCst)
    }

    /// Registers an HDD write to `ranges` (`(offset, len)`, in bounds) and makes the touched regions
    /// durable. The HDD must not be modified before this returns `Ok`.
    pub fn begin_hdd_write(&self, ranges: &[(u64, u64)]) -> io::Result<HddWriteGuard<'_>> {
        let parity = loop {
            let e = self.epoch.load(SeqCst);
            let parity = (e & 1) as usize;
            self.in_flight[parity].fetch_add(1, SeqCst);
            if self.epoch.load(SeqCst) == e {
                break parity;
            }
            self.in_flight[parity].fetch_sub(1, SeqCst);
        };
        let touches_sample = ranges
            .iter()
            .any(|&(off, len)| crate::engine::overlaps_hdd_state_samples(self.hdd_capacity, off, len));
        if touches_sample {
            self.sample_epoch.fetch_add(1, SeqCst);
        }
        self.hdd_writes.fetch_add(1, SeqCst);
        let guard = HddWriteGuard { tracker: self, parity, touches_sample };

        // Record in `current` first, then check `durable`: `commit_index` closes the fast path before
        // it snapshots `current`, so a writer that still sees it open is always in the snapshot.
        for r in self.regions(ranges) {
            self.current[(r / 64) as usize].fetch_or(1 << (r % 64), SeqCst);
        }
        if !self.fast_path.load(SeqCst) || !self.regions(ranges).all(|r| self.is_durable(r)) {
            self.persist_marks(ranges)?;
        }
        Ok(guard)
    }

    fn regions<'r>(&self, ranges: &'r [(u64, u64)]) -> impl Iterator<Item = u64> + 'r {
        let (size, last) = (self.region_bytes, self.region_count.saturating_sub(1));
        ranges
            .iter()
            .filter(|&&(_, len)| len > 0)
            .flat_map(move |&(off, len)| (off / size).min(last)..=((off + len - 1) / size).min(last))
    }

    fn is_durable(&self, region: u64) -> bool {
        self.durable[(region / 64) as usize].load(SeqCst) & (1 << (region % 64)) != 0
    }

    #[cold]
    fn persist_marks(&self, ranges: &[(u64, u64)]) -> io::Result<()> {
        let mut sb = self.sb_state.lock();
        if self.regions(ranges).all(|r| self.is_durable(r)) {
            return Ok(()); // Another writer persisted them while we waited for the lock.
        }
        let Some(map) = sb.region_map.as_mut() else {
            // Only after a failed first checkpoint: overwrite whatever that attempt left behind.
            self.sb_mgr.write(&mut sb)?;
            self.durable.iter().for_each(|w| w.store(u64::MAX, SeqCst));
            return Ok(());
        };
        // Also persist what concurrent writers recorded, so they share this one flush.
        for (bits, cur) in map.bits.iter_mut().zip(&self.current) {
            *bits |= cur.load(SeqCst);
        }
        for r in self.regions(ranges) {
            map.bits[(r / 64) as usize] |= 1 << (r % 64);
        }
        sb.clear_crash_safe_flag();
        self.sb_mgr.write(&mut sb)?;
        if let Some(map) = &sb.region_map {
            for (d, &bits) in self.durable.iter().zip(&map.bits) {
                d.store(bits, SeqCst);
            }
        }
        Ok(())
    }

    /// Starts recording into a fresh map and waits until every write that began earlier has finished.
    /// New writes are not blocked. Returns `false` if that took longer than `timeout` or `cancelled`
    /// returned `true`; the persisted index and map then simply stay in effect.
    ///
    /// Callers must serialize `start_epoch` + `commit_index` pairs.
    pub fn start_epoch(&self, timeout: Duration, cancelled: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        let drained = |parity: usize| loop {
            if self.in_flight[parity].load(SeqCst) == 0 {
                return true;
            }
            if cancelled() || Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let old = (self.epoch.load(SeqCst) & 1) as usize;
        // Stragglers of an earlier epoch that timed out must be gone before their counter is reused.
        if !drained(old ^ 1) {
            return false;
        }
        self.current.iter().for_each(|w| w.store(0, SeqCst));
        self.epoch.fetch_add(1, SeqCst);
        drained(old)
    }

    /// Atomically publishes a new persisted index (`update` sets its superblock fields) together with
    /// the regions written since `start_epoch`.
    pub fn commit_index(&self, update: impl FnOnce(&mut Superblock)) -> io::Result<()> {
        let mut sb = self.sb_state.lock();
        self.fast_path.store(false, SeqCst);
        let bits: Vec<u64> = self.current.iter().map(|w| w.load(SeqCst)).collect();
        let previous = sb.clone();
        update(&mut sb);
        sb.region_map =
            Some(RegionMap { index_generation: sb.index_generation, region_bytes: self.region_bytes, bits: bits.clone() });
        if bits.iter().any(|&w| w != 0) {
            sb.clear_crash_safe_flag();
        }
        let res = self.sb_mgr.write(&mut sb);
        for (d, &new) in self.durable.iter().zip(&bits) {
            // After a failed write either superblock may be the one on disk: trust only common marks.
            let keep = if res.is_ok() { new } else { new & d.load(SeqCst) };
            d.store(keep, SeqCst);
        }
        if res.is_err() {
            *sb = previous;
        }
        self.fast_path.store(true, SeqCst);
        res
    }

    /// Persists that there is no read-cache index (cold cache), so no region needs marking.
    pub fn drop_index(&self, update: impl FnOnce(&mut Superblock)) -> io::Result<()> {
        let mut sb = self.sb_state.lock();
        sb.clear_index();
        update(&mut sb);
        self.sb_mgr.write(&mut sb)?;
        self.durable.iter().for_each(|w| w.store(u64::MAX, SeqCst));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::virtual_dev::{VirtualCacheConfig, VirtualCacheStore};
    use crate::superblock::{IDX_FLAG_CRASH_SAFE, IDX_FLAG_VALID};

    const HDD: u64 = 64 * MIB;

    fn tracker() -> (Arc<VirtualCacheStore>, RegionTracker) {
        let store = VirtualCacheStore::new_shared(VirtualCacheConfig {
            capacity_bytes: 4 << 20,
            volatile_write_cache: true,
            ..Default::default()
        })
        .unwrap();
        let mgr = Arc::new(SuperblockManager::new(store.clone()));
        let mut sb = Superblock::layout(4 << 20, 65536, 12, 4096).unwrap();
        mgr.write(&mut sb).unwrap();
        let t = RegionTracker::new(HDD, Arc::new(Mutex::new(sb)), mgr);
        (store, t)
    }

    fn commit(t: &RegionTracker, gen: u64) -> io::Result<()> {
        assert!(t.start_epoch(Duration::from_secs(5), || false));
        t.commit_index(|sb| {
            sb.index_generation = gen;
            sb.index_flags = IDX_FLAG_VALID | IDX_FLAG_CRASH_SAFE;
        })
    }

    /// Regions marked in the superblock that would survive a power loss right now.
    fn durable_regions(store: &Arc<VirtualCacheStore>) -> Vec<u64> {
        let image = store.snapshot_committed();
        let survivor = VirtualCacheStore::new_shared(VirtualCacheConfig {
            capacity_bytes: 4 << 20,
            ..Default::default()
        })
        .unwrap();
        crate::traits::CacheStore::write_at(&*survivor, 0, &image).unwrap();
        let sb = SuperblockManager::new(survivor).load().unwrap().unwrap();
        let map = sb.region_map.expect("region map present");
        (0..HDD / MIB).filter(|r| map.contains(r * MIB)).collect()
    }

    #[test]
    fn region_size_scales_and_always_fits_the_superblock() {
        for cap in [1u64, 4096, MIB, 500_000_000_000, 1_000_000_000_000, 4_000_000_000_000, 30 << 40] {
            let size = region_bytes_for(cap);
            assert_eq!(size % MIB, 0);
            assert!(cap.div_ceil(size) <= REGION_MAP_MAX_BITS, "{cap}");
        }
        assert_eq!(region_bytes_for(1_000_000_000_000), 32 * MIB);
    }

    #[test]
    fn regions_are_durable_before_the_write_and_cost_one_flush_each() {
        let (store, t) = tracker();
        // No persisted index: nothing to protect, so no superblock writes at all.
        let before = store.stats().writes();
        drop(t.begin_hdd_write(&[(5 * MIB, 512)]).unwrap());
        assert_eq!(store.stats().writes(), before);

        commit(&t, 1).unwrap();
        assert!(durable_regions(&store).is_empty());
        let before = store.stats().writes();
        // Crosses from region 2 into region 3, plus one far away: one combined superblock write.
        let g = t.begin_hdd_write(&[(3 * MIB - 512, 1024), (40 * MIB, 4096)]).unwrap();
        assert_eq!(durable_regions(&store), vec![2, 3, 40]);
        drop(g);
        for _ in 0..100 {
            drop(t.begin_hdd_write(&[(2 * MIB, 4096)]).unwrap());
        }
        assert_eq!(store.stats().writes(), before + 1);

        commit(&t, 2).unwrap();
        assert!(durable_regions(&store).is_empty(), "a new index starts with a clean map");
    }

    #[test]
    fn writes_during_a_checkpoint_are_carried_into_the_new_map() {
        let (store, t) = tracker();
        commit(&t, 1).unwrap();
        drop(t.begin_hdd_write(&[(MIB, 512)]).unwrap());
        assert!(t.start_epoch(Duration::from_secs(5), || false));
        drop(t.begin_hdd_write(&[(7 * MIB, 512)]).unwrap());
        // Until the new index is committed, the old one still needs both marks.
        assert_eq!(durable_regions(&store), vec![1, 7]);
        t.commit_index(|sb| sb.index_generation = 2).unwrap();
        assert_eq!(durable_regions(&store), vec![7]);
    }

    #[test]
    fn checkpoint_waits_for_earlier_writes_and_gives_up_safely() {
        let (store, t) = tracker();
        commit(&t, 1).unwrap();
        let slow = t.begin_hdd_write(&[(9 * MIB, 512)]).unwrap();
        assert!(!t.start_epoch(Duration::from_millis(20), || false));
        assert!(!t.start_epoch(Duration::from_millis(20), || false), "straggler still running");
        assert!(!t.start_epoch(Duration::from_secs(60), || true), "cancellation is immediate");
        assert_eq!(durable_regions(&store), vec![9], "an aborted checkpoint keeps the old marks");
        drop(slow);
        commit(&t, 2).unwrap();
        assert!(durable_regions(&store).is_empty());
    }

    #[test]
    fn failed_commit_keeps_protecting_both_possible_indexes() {
        let (store, t) = tracker();
        commit(&t, 1).unwrap();
        drop(t.begin_hdd_write(&[(MIB, 512)]).unwrap());
        store.faults().fail_after_writes(0);
        assert!(commit(&t, 2).is_err());
        assert!(t.begin_hdd_write(&[(3 * MIB, 512)]).is_err(), "no HDD write without a durable mark");
        store.faults().revive();
        drop(t.begin_hdd_write(&[(MIB, 512)]).unwrap());
        assert!(durable_regions(&store).contains(&1));
    }

    #[test]
    fn concurrent_writers_and_checkpoints_never_run_unmarked() {
        let (store, t) = tracker();
        commit(&t, 1).unwrap();
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            for w in 0..4u64 {
                let (t, stop, store) = (&t, &stop, &store);
                s.spawn(move || {
                    let mut i = w;
                    while !stop.load(SeqCst) {
                        i = (i * 5 + 3 + w) % (HDD / MIB);
                        let g = t.begin_hdd_write(&[(i * MIB, 512)]).unwrap();
                        assert!(durable_regions(store).contains(&i), "region {i} written while unmarked");
                        drop(g);
                    }
                });
            }
            for gen in 2..150 {
                commit(&t, gen).unwrap();
                std::thread::yield_now();
            }
            stop.store(true, SeqCst);
        });
    }
}
