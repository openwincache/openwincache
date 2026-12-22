//! Continuous adaptive trickle-flusher for write-back mode.
//!
//! Coalesces dirty overlays in sequence order, sorts resulting non-overlapping extents by HDD LBA
//! for sequential sweeps, paces throughput by journal fill tier + measured HDD EWMA latency (SMR
//! protection), yields immediately to foreground reads, and feeds the write-to-read promotion
//! filter.

use crate::aligned::AlignedBuffer;
use crate::eviction::S3FifoCache;
use crate::journal::{BatchItem, WriteBackJournal};
use crate::regions::RegionTracker;
use crate::superblock::{Superblock, SuperblockManager};
use crate::traits::BlockDevice;
use openwincache_protocol::EnginePolicy;
use parking_lot::{Condvar, Mutex, RwLock};
use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const MAX_COALESCED_WRITE: usize = 4 * 1024 * 1024;

/// Coalesces `items` (in sequence order) into disjoint, LBA-sorted `(hdd_offset, data)` runs.
///
/// Uses in-place append and in-place overwrite fast paths to stay O(N) even across large multi-MB
/// sequential write batches.
pub fn coalesce_batch(items: &[BatchItem]) -> Vec<(u64, Vec<u8>)> {
    let mut map: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
    for item in items {
        if item.data.is_empty() {
            continue;
        }
        let s_new = item.hdd_offset;
        let e_new = s_new + item.data.len() as u64;

        // Fast path 1: in-place overwrite completely contained inside an existing run.
        // Fast path 2: in-place contiguous append when no right-hand neighbor overlaps/touches.
        if let Some((&ps, _)) = map.range(..=s_new).next_back() {
            let p_end = ps + map[&ps].len() as u64;
            if ps <= s_new && e_new <= p_end {
                let pv = map.get_mut(&ps).unwrap();
                let o = (s_new - ps) as usize;
                pv[o..o + item.data.len()].copy_from_slice(&item.data);
                continue;
            }
            if p_end == s_new
                && map[&ps].len() + item.data.len() <= MAX_COALESCED_WRITE
                && map.range(s_new..=e_new).next().is_none()
            {
                let pv = map.get_mut(&ps).unwrap();
                pv.extend_from_slice(&item.data);
                continue;
            }
        }

        // General path: move (not clone) all existing extents that overlap or touch [s_new, e_new].
        let mut keys_to_merge: Vec<u64> = Vec::new();
        if let Some((&ps, pv)) = map.range(..s_new).next_back() {
            if ps + pv.len() as u64 >= s_new {
                keys_to_merge.push(ps);
            }
        }
        for (&k, _) in map.range(s_new..=e_new) {
            if keys_to_merge.last() != Some(&k) {
                keys_to_merge.push(k);
            }
        }

        if keys_to_merge.is_empty() && item.data.len() <= MAX_COALESCED_WRITE {
            map.insert(s_new, item.data.clone());
            continue;
        }

        let mut to_merge: Vec<(u64, Vec<u8>)> = Vec::with_capacity(keys_to_merge.len());
        for k in keys_to_merge {
            if let Some(v) = map.remove(&k) {
                to_merge.push((k, v));
            }
        }

        let merged_start = to_merge.first().map_or(s_new, |(k, _)| (*k).min(s_new));
        let merged_end = to_merge
            .iter()
            .map(|(k, v)| *k + v.len() as u64)
            .max()
            .unwrap_or(e_new)
            .max(e_new);
        let total = (merged_end - merged_start) as usize;
        let mut buf = vec![0u8; total];
        for (k, v) in to_merge {
            let o = (k - merged_start) as usize;
            buf[o..o + v.len()].copy_from_slice(&v);
        }
        let o = (s_new - merged_start) as usize;
        buf[o..o + item.data.len()].copy_from_slice(&item.data);

        // Split into <= MAX_COALESCED_WRITE chunks.
        if buf.len() <= MAX_COALESCED_WRITE {
            map.insert(merged_start, buf);
        } else {
            let mut off = 0usize;
            while off < buf.len() {
                let take = (buf.len() - off).min(MAX_COALESCED_WRITE);
                map.insert(merged_start + off as u64, buf[off..off + take].to_vec());
                off += take;
            }
        }
    }
    map.into_iter().collect()
}

/// Coalesces `items` into LBA-sorted 4 KiB-aligned runs for zero-copy overlapped IOCP HDD writes.
pub fn coalesce_batch_aligned(items: &[BatchItem]) -> Vec<(u64, AlignedBuffer)> {
    coalesce_batch(items)
        .into_iter()
        .map(|(off, v)| {
            let mut ab = AlignedBuffer::new(v.len());
            ab.copy_from_slice(&v);
            (off, ab)
        })
        .collect()
}

fn now_unix_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64)
}

pub struct FlusherContext {
    pub hdd: Arc<dyn BlockDevice>,
    pub journal: Arc<WriteBackJournal>,
    pub read_cache: Arc<S3FifoCache>,
    pub sb_mgr: Arc<SuperblockManager>,
    pub sb_state: Arc<Mutex<Superblock>>,
    pub regions: Arc<RegionTracker>,
    /// Set whenever the resident set diverges from the persisted read-cache index.
    pub index_dirty: AtomicBool,
    pub policy: RwLock<EnginePolicy>,
    pub block_size: u64,
    pub fg_reads_in_flight: AtomicUsize,
    pub last_fg_read_ns: AtomicU64,
    pub last_write_ns: AtomicU64,
    pub paused: AtomicBool,
    pub paused_for_fg: AtomicBool,
    pub urgent: AtomicBool,
    pub flusher_sleeping: AtomicBool,
    pub wake: Arc<(Mutex<()>, Condvar)>,
    pub space_wait: (Mutex<()>, Condvar),
    pub bytes_flushed: AtomicU64,
    pub hdd_latency_ewma_us: AtomicU64,
    pub flusher_rate_bps: AtomicU64,
    pub flush_lock: Mutex<()>,
    pub version_bump: Box<dyn Fn(u64) + Send + Sync>,
    pub promote_after_flush: Box<dyn Fn(u64) + Send + Sync>,
}

impl FlusherContext {
    pub fn record_hdd_latency_us(&self, us: u64) {
        let prev = self.hdd_latency_ewma_us.load(Ordering::Relaxed);
        let next = if prev == 0 { us } else { (prev * 7 + us) / 8 };
        self.hdd_latency_ewma_us.store(next, Ordering::Relaxed);
    }

    /// Lock-free fast-path wakeup for the background flusher when new writes arrive.
    pub fn notify_flusher(&self) {
        if self.flusher_sleeping.load(Ordering::SeqCst) {
            let _g = self.wake.0.lock();
            self.wake.1.notify_one();
        }
    }

    /// Unconditionally wakes the background flusher (even while holding in a defer-write window).
    pub fn wake_flusher(&self) {
        let _g = self.wake.0.lock();
        self.wake.1.notify_all();
    }

    /// Signals urgent high-pressure draining (e.g. journal >= 70% full or writer backpressure).
    pub fn signal_urgent(&self) {
        self.urgent.store(true, Ordering::SeqCst);
        let _g = self.wake.0.lock();
        self.wake.1.notify_all();
    }

    /// Waits briefly for the background flusher to complete a batch and reclaim journal space.
    pub fn wait_for_space(&self, timeout: Duration) {
        let mut g = self.space_wait.0.lock();
        self.space_wait.1.wait_for(&mut g, timeout);
    }

    /// Flushes one batch from the journal to the HDD. Returns `true` if a batch was flushed.
    pub fn flush_one_batch(&self, max_bytes: usize, yield_on_fg: bool) -> io::Result<bool> {
        let _fg = self.flush_lock.lock();
        if yield_on_fg && self.fg_reads_in_flight.load(Ordering::Relaxed) > 0 {
            self.paused_for_fg.store(true, Ordering::Relaxed);
            return Ok(false);
        }
        let Some(batch) = self.journal.peek_batch(max_bytes)? else {
            self.paused_for_fg.store(false, Ordering::Relaxed);
            self.urgent.store(false, Ordering::Relaxed);
            return Ok(false);
        };
        let runs = coalesce_batch_aligned(&batch.items);
        if !runs.is_empty() {
            // Mark every touched region durably before the HDD changes, and keep the write registered
            // until the affected cache blocks are invalidated below.
            let ranges: Vec<(u64, u64)> = runs.iter().map(|(off, buf)| (*off, buf.len() as u64)).collect();
            let _hdd_write = self.regions.begin_hdd_write(&ranges)?;
            let t0 = Instant::now();
            let mut total_bytes = 0u64;
            // Submit LBA-sorted aligned runs in pipelined sub-batches (up to 4 runs / ~8-16 MiB
            // per NCQ wave) so the HDD stays 100% streaming while foreground reads can still
            // interleave promptly between waves when `yield_on_fg` is enabled.
            const SUB_BATCH_RUNS: usize = 4;
            for wave in runs.chunks(SUB_BATCH_RUNS) {
                if yield_on_fg && self.fg_reads_in_flight.load(Ordering::Relaxed) > 0 {
                    self.paused_for_fg.store(true, Ordering::Relaxed);
                    // Wait briefly for in-flight foreground read to finish before next HDD wave.
                    for _ in 0..8 {
                        if self.fg_reads_in_flight.load(Ordering::Relaxed) == 0 {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    self.paused_for_fg.store(false, Ordering::Relaxed);
                }
                let ops: Vec<(u64, &[u8])> =
                    wave.iter().map(|(off, buf)| (*off, buf.as_ref())).collect();
                let wave_bytes: u64 = ops.iter().map(|(_, d)| d.len() as u64).sum();
                let io_t = Instant::now();
                self.hdd.write_batch(&ops)?;
                let per_op_us =
                    (io_t.elapsed().as_micros() as u64) / (ops.len().max(1) as u64);
                self.record_hdd_latency_us(per_op_us.max(1));
                total_bytes += wave_bytes;
            }
            self.hdd.flush()?;
            self.bytes_flushed.fetch_add(total_bytes, Ordering::Relaxed);
            let elapsed = t0.elapsed().as_secs_f64().max(1e-6);
            self.flusher_rate_bps.store((total_bytes as f64 / elapsed) as u64, Ordering::Relaxed);

            // Invalidate read-cache blocks covered by the flushed writes.
            for item in &batch.items {
                if item.data.is_empty() {
                    continue;
                }
                let b0 = item.hdd_offset / self.block_size;
                let b1 = (item.hdd_offset + item.data.len() as u64 - 1) / self.block_size;
                for b in b0..=b1 {
                    (self.version_bump)(b);
                    if self.read_cache.invalidate(b) {
                        self.index_dirty.store(true, Ordering::SeqCst);
                    }
                }
            }
        }
        let write_to_read = self.policy.read().write_to_read_promotion;

        // Persist flushed_seq + journal_head in the alternating superblock BEFORE reclaiming ring space.
        let comp = self.journal.plan_completion(&batch);
        {
            let mut sb = self.sb_state.lock();
            sb.flushed_seq = comp.flushed_seq;
            sb.journal_head = comp.head_l;
            self.sb_mgr.write(&mut sb)?;
        }
        let raw_hits = self.journal.complete(&batch, &comp);
        if !self.journal.has_dirty() || self.journal.fill_pct() < 50.0 {
            self.urgent.store(false, Ordering::Relaxed);
        }
        // Wake any foreground writer waiting on journal space immediately.
        {
            let _sg = self.space_wait.0.lock();
            self.space_wait.1.notify_all();
        }

        if write_to_read && !raw_hits.is_empty() {
            let mut promo_blocks: Vec<u64> = Vec::with_capacity(raw_hits.len());
            for (off, len) in raw_hits {
                if len == 0 {
                    continue;
                }
                let b0 = off / self.block_size;
                let b1 = (off + len as u64 - 1) / self.block_size;
                for b in b0..=b1 {
                    promo_blocks.push(b);
                }
            }
            promo_blocks.sort_unstable();
            promo_blocks.dedup();
            for b in promo_blocks {
                (self.promote_after_flush)(b);
            }
        }
        self.paused_for_fg.store(false, Ordering::Relaxed);
        Ok(true)
    }

    /// Drains all dirty batches from the journal to the HDD using large 32 MiB elevator-sorted
    /// sweeps. Returns `Ok(true)` if at least one batch was flushed, or `Ok(false)` if the
    /// journal was already completely clean.
    pub fn flush_all(&self) -> io::Result<bool> {
        let mut flushed_any = false;
        while self.flush_one_batch(32 * 1024 * 1024, false)? {
            flushed_any = true;
        }
        Ok(flushed_any)
    }

    /// Drains the journal like [`Self::flush_all`] but stops once `budget` has elapsed. Whatever is
    /// left stays safely in the SSD journal and is replayed on the next start.
    pub fn flush_within(&self, budget: Duration) -> io::Result<()> {
        // Small batches: a batch of scattered 4 KiB writes can take an HDD several seconds.
        const BATCH_BYTES: usize = 4 * 1024 * 1024;
        let deadline = Instant::now() + budget;
        while Instant::now() < deadline && self.flush_one_batch(BATCH_BYTES, false)? {}
        Ok(())
    }
}

pub struct TrickleFlusher {
    ctx: Arc<FlusherContext>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl TrickleFlusher {
    pub fn start(ctx: Arc<FlusherContext>, fg_idle_gap: Duration) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let c = ctx.clone();
        let st = stop.clone();
        let thread = std::thread::Builder::new()
            .name("owc-flusher".into())
            .spawn(move || Self::run(c, st, fg_idle_gap))?;
        Ok(TrickleFlusher { ctx, stop, thread: Some(thread) })
    }

    pub fn notify(&self) {
        self.ctx.notify_flusher();
    }

    pub fn context(&self) -> &Arc<FlusherContext> {
        &self.ctx
    }

    fn wait_interruptible(ctx: &FlusherContext, stop: &AtomicBool, dur: Duration) {
        if dur.is_zero() || stop.load(Ordering::SeqCst) {
            return;
        }
        let mut g = ctx.wake.0.lock();
        if stop.load(Ordering::SeqCst) {
            return;
        }
        ctx.flusher_sleeping.store(true, Ordering::SeqCst);
        ctx.wake.1.wait_for(&mut g, dur);
        ctx.flusher_sleeping.store(false, Ordering::Release);
    }

    /// Sleeps during a defer-write hold window without marking `flusher_sleeping = true`, so
    /// routine foreground writes do not churn-wake the flusher on every I/O while `signal_urgent`,
    /// `wake_flusher` (policy/profile changes, full UNMAP), and `stop` still wake it immediately.
    fn wait_defer(ctx: &FlusherContext, stop: &AtomicBool, dur: Duration) {
        if dur.is_zero() || stop.load(Ordering::SeqCst) {
            return;
        }
        let mut g = ctx.wake.0.lock();
        if stop.load(Ordering::SeqCst) {
            return;
        }
        ctx.wake.1.wait_for(&mut g, dur);
    }

    fn run(ctx: Arc<FlusherContext>, stop: Arc<AtomicBool>, fg_idle_gap: Duration) {
        const MICRO_COALESCE_NS: u64 = 4_000_000; // 4 ms micro-burst coalescing for tiny writes
        const MICRO_COALESCE_BYTES: u64 = 512 * 1024;
        const FG_RECENT_NS: u64 = 250_000_000; // 250 ms foreground-read contention window
        const DEFER_HIGH_WATER_FILL_PCT: f64 = 50.0;
        const DEFER_POLL_SLICE: Duration = Duration::from_millis(250);

        while !stop.load(Ordering::SeqCst) {
            if ctx.paused.load(Ordering::Relaxed) || !ctx.journal.has_dirty() {
                ctx.paused_for_fg.store(false, Ordering::Relaxed);
                let mut g = ctx.wake.0.lock();
                ctx.flusher_sleeping.store(true, Ordering::SeqCst);
                if !stop.load(Ordering::SeqCst)
                    && (ctx.paused.load(Ordering::Relaxed) || !ctx.journal.has_dirty())
                {
                    ctx.wake.1.wait_for(&mut g, Duration::from_millis(500));
                }
                ctx.flusher_sleeping.store(false, Ordering::Release);
                continue;
            }
            let urgent = ctx.urgent.load(Ordering::Relaxed);
            let fill = ctx.journal.fill_pct();
            let pol = ctx.policy.read().clone();

            // Defer-write hold window: hold dirty overlays in the crash-safe SSD journal until the
            // oldest live write reaches `defer_write_secs`, so repeated overwrites coalesce into a
            // single final HDD write and short-lived temp files drop via UNMAP before hitting HDD.
            // Bypass immediately under pressure (urgent, >=50% journal fill, or >=50% max dirty),
            // when all overlays were UNMAP'd (reclaim ring with 0 HDD writes), or after recovery.
            if !urgent
                && pol.defer_write_secs > 0
                && fill < DEFER_HIGH_WATER_FILL_PCT
                && ctx.journal.dirty_bytes() < pol.max_dirty_bytes / 2
            {
                if let Some(Some(oldest)) = ctx.journal.oldest_live_written_at() {
                    let defer = Duration::from_secs(pol.defer_write_secs as u64);
                    let elapsed = oldest.elapsed();
                    if elapsed < defer {
                        ctx.paused_for_fg.store(false, Ordering::Relaxed);
                        Self::wait_defer(&ctx, &stop, (defer - elapsed).min(DEFER_POLL_SLICE));
                        continue;
                    }
                }
            }

            if !urgent && ctx.fg_reads_in_flight.load(Ordering::Relaxed) > 0 {
                ctx.paused_for_fg.store(true, Ordering::Relaxed);
                Self::wait_interruptible(&ctx, &stop, Duration::from_millis(2));
                continue;
            }
            let now_ns = now_unix_ns();
            let last_fg_ns = ctx.last_fg_read_ns.load(Ordering::Relaxed);
            if !urgent && last_fg_ns > 0 && !fg_idle_gap.is_zero() {
                if now_ns.saturating_sub(last_fg_ns) < fg_idle_gap.as_nanos() as u64 {
                    ctx.paused_for_fg.store(true, Ordering::Relaxed);
                    Self::wait_interruptible(&ctx, &stop, Duration::from_millis(2));
                    continue;
                }
            }

            // For tiny <512 KiB write bursts when not urgent, wait up to 4 ms so consecutive
            // small writes coalesce into one sequential HDD sweep + single flush barrier.
            if !urgent && ctx.journal.dirty_bytes() < MICRO_COALESCE_BYTES {
                let last_w = ctx.last_write_ns.load(Ordering::Relaxed);
                if last_w > 0 && now_ns.saturating_sub(last_w) < MICRO_COALESCE_NS {
                    Self::wait_interruptible(&ctx, &stop, Duration::from_millis(4));
                    continue;
                }
            }

            let smr_slow =
                ctx.hdd_latency_ewma_us.load(Ordering::Relaxed) > pol.smr_latency_threshold_us;
            let fg_recent = last_fg_ns > 0 && now_ns.saturating_sub(last_fg_ns) < FG_RECENT_NS;

            let (batch_bytes, pause_ms, pace_bw) = if smr_slow {
                // SMR garbage-collection protection: smaller sweeps + breathing room.
                let b = if urgent || fill > 80.0 {
                    2 * 1024 * 1024
                } else if fill >= 40.0 {
                    1024 * 1024
                } else {
                    512 * 1024
                };
                let p = if urgent || fill > 80.0 { 5 } else { 20 };
                (b, p, true)
            } else if fg_recent && !urgent {
                // Foreground reads active recently: keep sweeps modest so read latency stays low.
                let b = if fill > 75.0 {
                    4 * 1024 * 1024
                } else if fill >= 40.0 {
                    2 * 1024 * 1024
                } else {
                    512 * 1024
                };
                let p = if fill > 75.0 { 0 } else { 5 };
                (b, p, true)
            } else {
                // HDD is idle (or under write backpressure): stream large elevator-sorted sweeps
                // at full native HDD speed with zero artificial sleep so dirty data drains fast
                // and sustained writes never hit a 0 MB/s cliff.
                let b = if urgent || fill > 60.0 {
                    16 * 1024 * 1024
                } else if fill >= 20.0 {
                    8 * 1024 * 1024
                } else {
                    4 * 1024 * 1024
                };
                (b, 0u64, false)
            };

            // Cap background batch to at most half the journal ring so the writer can keep
            // streaming into the other half (double-buffering) instead of hitting StorageFull.
            let half_ring = (ctx.journal.capacity() / 2) as usize;
            let batch_bytes = if half_ring >= 256 * 1024 {
                batch_bytes.min(half_ring)
            } else {
                batch_bytes
            };

            let t0 = Instant::now();
            match ctx.flush_one_batch(batch_bytes, !urgent) {
                Ok(true) => {
                    if pace_bw {
                        let bw_pct = if fill > 80.0 {
                            pol.flusher_max_bw_pct
                        } else if fill >= 40.0 {
                            (pol.flusher_min_bw_pct + pol.flusher_max_bw_pct) / 2
                        } else {
                            pol.flusher_min_bw_pct
                        }
                        .clamp(10, 100);
                        let io_ms = t0.elapsed().as_millis() as u64;
                        let duty_sleep = io_ms * (100 - bw_pct as u64) / bw_pct as u64;
                        let sleep_ms = pause_ms.max(duty_sleep).min(60);
                        if sleep_ms > 0 && !stop.load(Ordering::SeqCst) && !ctx.urgent.load(Ordering::Relaxed) {
                            Self::wait_interruptible(&ctx, &stop, Duration::from_millis(sleep_ms));
                        }
                    }
                }
                Ok(false) => {
                    Self::wait_interruptible(&ctx, &stop, Duration::from_millis(5));
                }
                Err(_) => {
                    Self::wait_interruptible(&ctx, &stop, Duration::from_millis(25));
                }
            }
        }
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        {
            let _g = self.ctx.wake.0.lock();
            self.ctx.wake.1.notify_all();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for TrickleFlusher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        {
            let _g = self.ctx.wake.0.lock();
            self.ctx.wake.1.notify_all();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesce_preserves_sequence_order_and_sorts_by_lba() {
        let items = vec![
            BatchItem { seq: 1, hdd_offset: 8192, data: vec![1u8; 4096], read_after_write: false },
            BatchItem { seq: 2, hdd_offset: 0, data: vec![2u8; 4096], read_after_write: false },
            // Newer write overlaps both previous regions:
            BatchItem { seq: 3, hdd_offset: 2048, data: vec![3u8; 8192], read_after_write: false },
        ];
        let runs = coalesce_batch(&items);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].0, 0);
        assert_eq!(runs[0].1.len(), 12288);
        assert!(runs[0].1[0..2048].iter().all(|&b| b == 2));
        assert!(runs[0].1[2048..10240].iter().all(|&b| b == 3));
        assert!(runs[0].1[10240..12288].iter().all(|&b| b == 1));
    }
}
