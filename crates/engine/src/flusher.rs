//! Continuous adaptive trickle-flusher for write-back mode.
//!
//! Coalesces dirty overlays in sequence order, sorts resulting non-overlapping extents by HDD LBA
//! for sequential sweeps, paces throughput by journal fill tier + measured HDD EWMA latency (SMR
//! protection), yields immediately to foreground reads, and feeds the write-to-read promotion
//! filter.

use crate::eviction::S3FifoCache;
use crate::journal::{BatchItem, WriteBackJournal};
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

const MAX_COALESCED_WRITE: usize = 1024 * 1024;

/// Coalesces `items` (in sequence order) into disjoint, LBA-sorted `(hdd_offset, data)` runs.
pub fn coalesce_batch(items: &[BatchItem]) -> Vec<(u64, Vec<u8>)> {
    let mut map: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
    for item in items {
        if item.data.is_empty() {
            continue;
        }
        let s_new = item.hdd_offset;
        let e_new = s_new + item.data.len() as u64;

        // Collect all existing extents that overlap or touch [s_new, e_new].
        let mut to_merge: Vec<(u64, Vec<u8>)> = Vec::new();
        if let Some((&ps, pv)) = map.range(..s_new).next_back() {
            if ps + pv.len() as u64 >= s_new {
                to_merge.push((ps, pv.clone()));
            }
        }
        let keys: Vec<u64> = map.range(s_new..=e_new).map(|(&k, _)| k).collect();
        for k in keys {
            if to_merge.last().is_some_and(|(lk, _)| *lk == k) {
                continue;
            }
            if let Some(v) = map.get(&k) {
                to_merge.push((k, v.clone()));
            }
        }
        for &(k, _) in &to_merge {
            map.remove(&k);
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
        let mut off = 0usize;
        while off < buf.len() {
            let take = (buf.len() - off).min(MAX_COALESCED_WRITE);
            map.insert(merged_start + off as u64, buf[off..off + take].to_vec());
            off += take;
        }
    }
    map.into_iter().collect()
}

pub struct FlusherContext {
    pub hdd: Arc<dyn BlockDevice>,
    pub journal: Arc<WriteBackJournal>,
    pub read_cache: Arc<S3FifoCache>,
    pub sb_mgr: Arc<SuperblockManager>,
    pub sb_state: Mutex<Superblock>,
    pub policy: RwLock<EnginePolicy>,
    pub block_size: u64,
    pub fg_reads_in_flight: AtomicUsize,
    pub last_fg_read_ns: AtomicU64,
    pub paused: AtomicBool,
    pub paused_for_fg: AtomicBool,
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

    /// Flushes one batch from the journal to the HDD. Returns `true` if a batch was flushed.
    pub fn flush_one_batch(&self, max_bytes: usize, yield_on_fg: bool) -> io::Result<bool> {
        let _fg = self.flush_lock.lock();
        if yield_on_fg && self.fg_reads_in_flight.load(Ordering::Relaxed) > 0 {
            self.paused_for_fg.store(true, Ordering::Relaxed);
            return Ok(false);
        }
        let Some(batch) = self.journal.peek_batch(max_bytes)? else {
            self.paused_for_fg.store(false, Ordering::Relaxed);
            return Ok(false);
        };
        let runs = coalesce_batch(&batch.items);
        let t0 = Instant::now();
        let mut total_bytes = 0u64;
        for (off, data) in &runs {
            if yield_on_fg && self.fg_reads_in_flight.load(Ordering::Relaxed) > 0 {
                // Yield between runs? We haven't marked completed yet, so yielding cleanly is safe,
                // OR finish the small batch; here we yield only before starting, and finish this batch
                // atomically so we don't duplicate work. Actually let's check:
                self.paused_for_fg.store(true, Ordering::Relaxed);
            }
            let io_t = Instant::now();
            self.hdd.write_at(*off, data)?;
            self.record_hdd_latency_us(io_t.elapsed().as_micros() as u64);
            total_bytes += data.len() as u64;
        }
        self.hdd.flush()?;
        self.bytes_flushed.fetch_add(total_bytes, Ordering::Relaxed);
        let elapsed = t0.elapsed().as_secs_f64().max(1e-6);
        self.flusher_rate_bps.store((total_bytes as f64 / elapsed) as u64, Ordering::Relaxed);

        // Invalidate read-cache blocks covered by the flushed writes.
        let write_to_read = self.policy.read().write_to_read_promotion;
        for item in &batch.items {
            let b0 = item.hdd_offset / self.block_size;
            let b1 = (item.hdd_offset + item.data.len() as u64 - 1) / self.block_size;
            for b in b0..=b1 {
                (self.version_bump)(b);
                self.read_cache.invalidate(b);
            }
        }

        // Persist flushed_seq + journal_head in the alternating superblock BEFORE reclaiming ring space.
        let comp = self.journal.plan_completion(&batch);
        {
            let mut sb = self.sb_state.lock();
            sb.flushed_seq = comp.flushed_seq;
            sb.journal_head = comp.head_l;
            self.sb_mgr.write(&mut sb)?;
        }
        let raw_hits = self.journal.complete(&batch, &comp);

        if write_to_read {
            let mut promo_blocks: Vec<u64> = Vec::new();
            for (off, len) in raw_hits {
                let b0 = off / self.block_size;
                let b1 = (off + len as u64 - 1) / self.block_size;
                for b in b0..=b1 {
                    if !promo_blocks.contains(&b) {
                        promo_blocks.push(b);
                    }
                }
            }
            for b in promo_blocks {
                (self.promote_after_flush)(b);
            }
        }
        self.paused_for_fg.store(false, Ordering::Relaxed);
        Ok(true)
    }

    pub fn flush_all(&self) -> io::Result<()> {
        while self.flush_one_batch(1024 * 1024, false)? {}
        Ok(())
    }
}

pub struct TrickleFlusher {
    ctx: Arc<FlusherContext>,
    stop: Arc<AtomicBool>,
    wake: Arc<(Mutex<()>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl TrickleFlusher {
    pub fn start(ctx: Arc<FlusherContext>, fg_idle_gap: Duration) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let wake = Arc::new((Mutex::new(()), Condvar::new()));
        let c = ctx.clone();
        let st = stop.clone();
        let wk = wake.clone();
        let thread = std::thread::Builder::new()
            .name("owc-flusher".into())
            .spawn(move || Self::run(c, st, wk, fg_idle_gap))?;
        Ok(TrickleFlusher { ctx, stop, wake, thread: Some(thread) })
    }

    pub fn notify(&self) {
        self.wake.1.notify_one();
    }

    pub fn context(&self) -> &Arc<FlusherContext> {
        &self.ctx
    }

    fn run(
        ctx: Arc<FlusherContext>,
        stop: Arc<AtomicBool>,
        wake: Arc<(Mutex<()>, Condvar)>,
        fg_idle_gap: Duration,
    ) {
        let epoch = Instant::now();
        let mut last_idle_check_base = epoch;
        let _ = &mut last_idle_check_base;
        while !stop.load(Ordering::SeqCst) {
            if ctx.paused.load(Ordering::Relaxed) || !ctx.journal.has_dirty() {
                ctx.paused_for_fg.store(false, Ordering::Relaxed);
                let mut g = wake.0.lock();
                wake.1.wait_for(&mut g, Duration::from_millis(25));
                continue;
            }
            if ctx.fg_reads_in_flight.load(Ordering::Relaxed) > 0 {
                ctx.paused_for_fg.store(true, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            let last_fg_ns = ctx.last_fg_read_ns.load(Ordering::Relaxed);
            if last_fg_ns > 0 && !fg_idle_gap.is_zero() {
                // Only sleep briefly if a foreground read just happened.
                let now_ns = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos() as u64);
                if now_ns.saturating_sub(last_fg_ns) < fg_idle_gap.as_nanos() as u64 {
                    ctx.paused_for_fg.store(true, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                }
            }

            let fill = ctx.journal.fill_pct();
            let pol = ctx.policy.read().clone();
            let smr_slow = ctx.hdd_latency_ewma_us.load(Ordering::Relaxed) > pol.smr_latency_threshold_us;

            let (batch_bytes, pause_ms) = if fill > 85.0 {
                (512 * 1024, if smr_slow { 5 } else { 0 })
            } else if fill >= 40.0 {
                (256 * 1024, if smr_slow { 20 } else { 5 })
            } else {
                (128 * 1024, if smr_slow { 40 } else { 15 })
            };
            let batch_bytes = if smr_slow { (batch_bytes / 2).max(65536) } else { batch_bytes };

            let t0 = Instant::now();
            match ctx.flush_one_batch(batch_bytes, true) {
                Ok(true) => {
                    // Pace bandwidth roughly between flusher_min_bw_pct and flusher_max_bw_pct.
                    let bw_pct = if fill > 85.0 {
                        pol.flusher_max_bw_pct
                    } else if fill >= 40.0 {
                        (pol.flusher_min_bw_pct + pol.flusher_max_bw_pct) / 2
                    } else {
                        pol.flusher_min_bw_pct
                    }
                    .clamp(10, 100);
                    let io_ms = t0.elapsed().as_millis() as u64;
                    let duty_sleep = io_ms * (100 - bw_pct as u64) / bw_pct as u64;
                    let sleep_ms = pause_ms.max(duty_sleep).min(100);
                    if sleep_ms > 0 && !stop.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(sleep_ms));
                    }
                }
                Ok(false) => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(25));
                }
            }
        }
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.wake.1.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for TrickleFlusher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.wake.1.notify_all();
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
