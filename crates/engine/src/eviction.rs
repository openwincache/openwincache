//! Sharded S3-FIFO read-cache index with probation (small) queue, main queue and ghost list.

use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};

const SHARDS: usize = 64;
const Q_SMALL: u8 = 0;
const Q_MAIN: u8 = 1;
const PIN_CREDIT: u8 = 3;
const FREQ_CAP: u8 = 3;

struct Entry {
    slot: u32,
    ticket: u64,
    queue: AtomicU8,
    freq: AtomicU8,
    pinned: bool,
    pin_credit: AtomicU8,
}

struct EvictState {
    small: VecDeque<(u64, u64)>,
    main: VecDeque<(u64, u64)>,
    small_count: usize,
    main_count: usize,
    ghost: VecDeque<u64>,
    ghost_set: HashSet<u64>,
    free: Vec<u32>,
    small_target: usize,
    ghost_cap: usize,
}

pub struct Reservation {
    pub slot: u32,
    pub to_main: bool,
}

pub struct S3FifoCache {
    shards: Vec<RwLock<HashMap<u64, Entry>>>,
    state: Mutex<EvictState>,
    slot_gen: Vec<AtomicU32>,
    ticket: AtomicU64,
    total_slots: usize,
    resident: AtomicUsize,
    pub evictions: AtomicU64,
}

fn shard_of(block: u64) -> usize {
    (block.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) as usize % SHARDS
}

fn small_target_for(slots: usize, pct: u8) -> usize {
    (slots * pct.clamp(1, 90) as usize / 100).max(1).min(slots.max(1))
}

impl S3FifoCache {
    pub fn new(total_slots: usize, probation_pct: u8) -> Self {
        let small_target = small_target_for(total_slots, probation_pct);
        S3FifoCache {
            shards: (0..SHARDS).map(|_| RwLock::new(HashMap::new())).collect(),
            state: Mutex::new(EvictState {
                small: VecDeque::new(),
                main: VecDeque::new(),
                small_count: 0,
                main_count: 0,
                ghost: VecDeque::new(),
                ghost_set: HashSet::new(),
                free: (0..total_slots as u32).rev().collect(),
                small_target,
                ghost_cap: total_slots.saturating_sub(small_target).max(1),
            }),
            slot_gen: (0..total_slots).map(|_| AtomicU32::new(0)).collect(),
            ticket: AtomicU64::new(1),
            total_slots,
            resident: AtomicUsize::new(0),
            evictions: AtomicU64::new(0),
        }
    }

    pub fn capacity_slots(&self) -> usize {
        self.total_slots
    }
    pub fn resident_blocks(&self) -> usize {
        self.resident.load(Ordering::Relaxed)
    }
    pub fn set_probation_pct(&self, pct: u8) {
        let mut st = self.state.lock();
        st.small_target = small_target_for(self.total_slots, pct);
        st.ghost_cap = self.total_slots.saturating_sub(st.small_target).max(1);
    }

    /// Atomic lookup that also records the hit (freq capped at 3). Returns (slot, slot generation).
    pub fn lookup_hit(&self, block: u64) -> Option<(u32, u32)> {
        let g = self.shards[shard_of(block)].read();
        let e = g.get(&block)?;
        let mut cur = e.freq.load(Ordering::Relaxed);
        while cur < FREQ_CAP {
            match e.freq.compare_exchange_weak(cur, cur + 1, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(v) => cur = v,
            }
        }
        Some((e.slot, self.slot_gen[e.slot as usize].load(Ordering::SeqCst)))
    }

    pub fn contains(&self, block: u64) -> bool {
        self.shards[shard_of(block)].read().contains_key(&block)
    }

    pub fn is_pinned(&self, block: u64) -> bool {
        self.shards[shard_of(block)].read().get(&block).is_some_and(|e| e.pinned)
    }

    pub fn gen_matches(&self, slot: u32, gen: u32) -> bool {
        self.slot_gen[slot as usize].load(Ordering::SeqCst) == gen
    }

    /// Reserves a slot for `block` (evicting if needed). The caller writes the data to the slot and
    /// then calls `commit`, or `release` if it gives up.
    pub fn reserve(&self, block: u64, freq_hint: u8, pinned: bool) -> Option<Reservation> {
        if self.total_slots == 0 {
            return None;
        }
        let mut st = self.state.lock();
        let slot = match st.free.pop() {
            Some(s) => s,
            None => self.evict_one(&mut st)?,
        };
        let to_main = pinned || freq_hint >= 2 || st.ghost_set.remove(&block);
        Some(Reservation { slot, to_main })
    }

    pub fn release(&self, slot: u32) {
        self.state.lock().free.push(slot);
    }

    /// Publishes the block. `still_valid` is evaluated under the shard lock (version check).
    pub fn commit(&self, block: u64, res: Reservation, pinned: bool, still_valid: impl FnOnce() -> bool) -> bool {
        let mut st = self.state.lock();
        let mut shard = self.shards[shard_of(block)].write();
        if !still_valid() || shard.contains_key(&block) {
            st.free.push(res.slot);
            return false;
        }
        let ticket = self.ticket.fetch_add(1, Ordering::Relaxed);
        let q = if res.to_main { Q_MAIN } else { Q_SMALL };
        shard.insert(
            block,
            Entry {
                slot: res.slot,
                ticket,
                queue: AtomicU8::new(q),
                freq: AtomicU8::new(0),
                pinned,
                pin_credit: AtomicU8::new(if pinned { PIN_CREDIT } else { 0 }),
            },
        );
        if res.to_main {
            st.main.push_back((block, ticket));
            st.main_count += 1;
        } else {
            st.small.push_back((block, ticket));
            st.small_count += 1;
        }
        self.resident.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// Removes a block from the index (write-through invalidation, flush, reset).
    pub fn invalidate(&self, block: u64) -> bool {
        let removed = self.shards[shard_of(block)].write().remove(&block);
        match removed {
            Some(e) => {
                self.slot_gen[e.slot as usize].fetch_add(1, Ordering::SeqCst);
                let mut st = self.state.lock();
                if e.queue.load(Ordering::Relaxed) == Q_MAIN {
                    st.main_count -= 1;
                } else {
                    st.small_count -= 1;
                }
                st.free.push(e.slot);
                self.resident.fetch_sub(1, Ordering::Relaxed);
                true
            }
            None => false,
        }
    }

    /// Drops everything (cold cache).
    pub fn clear(&self) {
        let mut st = self.state.lock();
        for s in &self.shards {
            s.write().clear();
        }
        for g in &self.slot_gen {
            g.fetch_add(1, Ordering::SeqCst);
        }
        st.small.clear();
        st.main.clear();
        st.small_count = 0;
        st.main_count = 0;
        st.ghost.clear();
        st.ghost_set.clear();
        st.free = (0..self.total_slots as u32).rev().collect();
        self.resident.store(0, Ordering::Relaxed);
    }

    fn remove_victim(&self, st: &mut EvictState, block: u64, ticket: u64, to_ghost: bool) -> Option<u32> {
        let mut shard = self.shards[shard_of(block)].write();
        // Re-verify ticket under the write lock because a concurrent `invalidate()` (and even
        // a subsequent re-insert of the same block) could have raced after `evict_one`'s read lock.
        match shard.get(&block) {
            Some(e) if e.ticket == ticket => {}
            _ => return None,
        }
        let e = shard.remove(&block)?;
        drop(shard);
        self.slot_gen[e.slot as usize].fetch_add(1, Ordering::SeqCst);
        self.resident.fetch_sub(1, Ordering::Relaxed);
        self.evictions.fetch_add(1, Ordering::Relaxed);
        if to_ghost {
            if st.ghost_set.insert(block) {
                st.ghost.push_back(block);
            }
            while st.ghost_set.len() > st.ghost_cap {
                match st.ghost.pop_front() {
                    Some(b) => {
                        st.ghost_set.remove(&b);
                    }
                    None => break,
                }
            }
        }
        Some(e.slot)
    }

    fn evict_one(&self, st: &mut EvictState) -> Option<u32> {
        let mut guard = 0usize;
        loop {
            guard += 1;
            if guard > self.total_slots * 16 + 128 {
                return None;
            }
            let from_small = (st.small_count > st.small_target || st.main_count == 0) && !st.small.is_empty();
            if from_small {
                let (b, t) = st.small.pop_front().unwrap();
                let (valid, promote) = {
                    let g = self.shards[shard_of(b)].read();
                    match g.get(&b) {
                        Some(e) if e.ticket == t && e.queue.load(Ordering::Relaxed) == Q_SMALL => {
                            let promote = e.freq.load(Ordering::Relaxed) > 0 || e.pinned;
                            if promote {
                                e.queue.store(Q_MAIN, Ordering::Relaxed);
                                e.freq.store(0, Ordering::Relaxed);
                            }
                            (true, promote)
                        }
                        _ => (false, false),
                    }
                };
                if !valid {
                    continue;
                }
                if promote {
                    st.small_count -= 1;
                    st.main.push_back((b, t));
                    st.main_count += 1;
                    continue;
                }
                if let Some(slot) = self.remove_victim(st, b, t, true) {
                    st.small_count -= 1;
                    return Some(slot);
                }
                // Concurrent `invalidate` already removed `b` and will decrement `small_count` once it acquires `st`.
                continue;
            } else {
                let Some((b, t)) = st.main.pop_front() else { return None };
                enum Act {
                    Skip,
                    Keep,
                    Evict,
                }
                let act = {
                    let g = self.shards[shard_of(b)].read();
                    match g.get(&b) {
                        Some(e) if e.ticket == t && e.queue.load(Ordering::Relaxed) == Q_MAIN => {
                            if e.pinned && e.pin_credit.load(Ordering::Relaxed) > 0 {
                                e.pin_credit.fetch_sub(1, Ordering::Relaxed);
                                Act::Keep
                            } else if e.freq.load(Ordering::Relaxed) > 0 {
                                e.freq.fetch_sub(1, Ordering::Relaxed);
                                Act::Keep
                            } else {
                                Act::Evict
                            }
                        }
                        _ => Act::Skip,
                    }
                };
                match act {
                    Act::Skip => continue,
                    Act::Keep => st.main.push_back((b, t)),
                    Act::Evict => {
                        if let Some(slot) = self.remove_victim(st, b, t, false) {
                            st.main_count -= 1;
                            return Some(slot);
                        }
                        // Concurrent `invalidate` removed `b`; retry eviction.
                        continue;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insert(c: &S3FifoCache, b: u64, hint: u8, pinned: bool) -> bool {
        match c.reserve(b, hint, pinned) {
            Some(r) => c.commit(b, r, pinned, || true),
            None => false,
        }
    }

    #[test]
    fn capacity_is_respected() {
        let c = S3FifoCache::new(10, 10);
        for b in 0..100 {
            assert!(insert(&c, b, 0, false));
            assert!(c.resident_blocks() <= 10);
        }
        assert_eq!(c.resident_blocks(), 10);
    }

    #[test]
    fn hot_set_survives_one_hit_scan() {
        let c = S3FifoCache::new(100, 10);
        // hot set enters main directly (freq hint >= 2) and keeps being hit
        for b in 0..50 {
            insert(&c, b, 2, false);
        }
        for _ in 0..3 {
            for b in 0..50 {
                assert!(c.lookup_hit(b).is_some());
            }
        }
        // scan of 10x cache size, each block seen once
        for b in 1000..2000 {
            insert(&c, b, 0, false);
        }
        let survivors = (0..50).filter(|b| c.contains(*b)).count();
        assert_eq!(survivors, 50, "scan must not evict the hot set");
    }

    #[test]
    fn pinned_blocks_resist_but_not_forever() {
        let c = S3FifoCache::new(20, 10);
        insert(&c, 1, 0, true);
        for b in 100..110 {
            insert(&c, b, 0, false);
        }
        assert!(c.contains(1));
        for b in 200..2000 {
            insert(&c, b, 0, false);
        }
        assert!(c.resident_blocks() <= 20);
    }

    #[test]
    fn ghost_hit_goes_to_main() {
        let c = S3FifoCache::new(10, 10);
        insert(&c, 1, 0, false); // small
        for b in 10..22 {
            insert(&c, b, 0, false); // push block 1 out of small into ghost without overflowing ghost_cap (9)
        }
        assert!(!c.contains(1));
        let r = c.reserve(1, 0, false).unwrap();
        assert!(r.to_main, "ghost hit should be admitted to main");
        c.release(r.slot);
    }

    #[test]
    fn invalidate_frees_slot_and_bumps_generation() {
        let c = S3FifoCache::new(4, 25);
        insert(&c, 5, 0, false);
        let (slot, gen) = c.lookup_hit(5).unwrap();
        assert!(c.gen_matches(slot, gen));
        assert!(c.invalidate(5));
        assert!(!c.gen_matches(slot, gen));
        assert!(!c.contains(5));
        assert!(!c.invalidate(5));
        assert_eq!(c.resident_blocks(), 0);
    }

    #[test]
    fn stale_version_commit_is_rejected() {
        let c = S3FifoCache::new(4, 25);
        let r = c.reserve(9, 0, false).unwrap();
        assert!(!c.commit(9, r, false, || false));
        assert!(!c.contains(9));
        assert_eq!(c.resident_blocks(), 0);
        // slot returned to the free list
        for b in 0..4 {
            assert!(insert(&c, b, 0, false));
        }
        assert_eq!(c.resident_blocks(), 4);
    }

    #[test]
    fn clear_resets() {
        let c = S3FifoCache::new(8, 10);
        for b in 0..8 {
            insert(&c, b, 0, false);
        }
        c.clear();
        assert_eq!(c.resident_blocks(), 0);
        for b in 0..8 {
            assert!(insert(&c, b + 100, 0, false));
        }
    }

    #[test]
    fn concurrent_evict_and_invalidate_never_panics() {
        use std::sync::Arc;
        let c = Arc::new(S3FifoCache::new(32, 20));
        let mut handles = Vec::new();
        for t in 0..4u64 {
            let c2 = c.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..2000u64 {
                    let b = (t * 17 + i) % 96;
                    if i % 3 == 0 {
                        c2.invalidate(b);
                    } else if let Some(r) = c2.reserve(b, (i % 3) as u8, false) {
                        c2.commit(b, r, false, || true);
                    }
                    let _ = c2.lookup_hit(b);
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert!(c.resident_blocks() <= 32);
    }
}
