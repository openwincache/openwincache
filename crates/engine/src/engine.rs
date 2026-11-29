//! Top-level CacheEngine coordinating read cache, write-back journal, flusher, sketch, and rules.

use crate::aligned::{AlignedBuffer, AlignedBufferPool};
use crate::eviction::{PrewarmEvictCursor, S3FifoCache};
use crate::flusher::{FlusherContext, TrickleFlusher};
use crate::journal::WriteBackJournal;
use crate::rules::{
    query_file_extents, scan_prewarm_candidates, PrewarmSource, RuleAction, RuleEngine,
};
use crate::seq_detect::{readahead_blocks, should_cache_read, SequentialDetector};
use crate::sketch::FrequencySketch;
use crate::superblock::{Superblock, SuperblockManager, FLAG_CLEAN_SHUTDOWN, FLAG_WRITE_BACK};
use crate::traits::{BlockDevice, CacheStore};
use openwincache_protocol::{
    CacheMode, CacheRule, CacheRuleKind, EnginePolicy, PrewarmPhase, PrewarmStatus, ServiceMode,
    TelemetrySnapshot, WorkloadProfile,
};
use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const VERSION_STRIPES: usize = 4096;
const PROMO_QUEUE_CAP: usize = 256;
const MAX_SKETCH_BYTES: u64 = 4 * 1024 * 1024;
/// Maximum number of contiguous 64 KiB blocks read in a single sequential HDD batch during pre-warm (1 MiB).
const PREWARM_BATCH_BLOCKS: usize = 16;

/// Computes a stable, non-zero 64-bit fingerprint for a physical HDD.
///
/// Prefers partition-table identity (`disk_guid`: GPT GUID or MBR signature) + capacity because
/// those live on the disk itself and survive SATA/USB/controller changes. Falls back to hardware
/// serial + capacity, then model + capacity. Returns `0` only if all inputs are empty/zero.
pub fn compute_hdd_fingerprint(guid: &str, serial: &str, model: &str, size_bytes: u64) -> u64 {
    let g = guid.trim();
    let s = serial.trim();
    let m = model.trim();
    if g.is_empty() && s.is_empty() && m.is_empty() && size_bytes == 0 {
        return 0;
    }
    // FNV-1a 64-bit hash of the strongest stable identifier + exact capacity.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    if !g.is_empty() {
        feed(b"guid:");
        feed(g.to_ascii_lowercase().as_bytes());
    } else if !s.is_empty() {
        feed(b"serial:");
        feed(s.to_ascii_lowercase().as_bytes());
    } else {
        feed(b"model:");
        feed(m.to_ascii_lowercase().as_bytes());
    }
    feed(b":size:");
    feed(&size_bytes.to_le_bytes());
    h.max(1)
}

/// Inspects an existing cache store to determine whether it contains uncommitted Write-Back
/// journal records that have not yet been flushed to the HDD.
pub fn store_has_dirty_journal(ssd: Arc<dyn CacheStore>) -> io::Result<bool> {
    let sb_mgr = SuperblockManager::new(ssd.clone());
    let Some(old) = sb_mgr.load()? else {
        return Ok(false);
    };
    if old.journal_size == 0 || old.block_size == 0 {
        return Ok(false);
    }
    let j = WriteBackJournal::recover(
        ssd,
        old.journal_offset,
        old.journal_size,
        old.block_size as u64,
        old.journal_head,
        old.flushed_seq,
    )?;
    Ok(j.has_dirty())
}

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub service_mode: ServiceMode,
    pub cache_mode: CacheMode,
    pub policy: EnginePolicy,
    pub iscsi_endpoint: String,
    pub fg_idle_gap: Duration,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            service_mode: ServiceMode::Sandbox,
            cache_mode: CacheMode::WriteThrough,
            policy: EnginePolicy::default(),
            iscsi_endpoint: "127.0.0.1:3260".into(),
            fg_idle_gap: Duration::from_millis(15),
        }
    }
}

#[derive(Default)]
pub struct TelemetryCounters {
    pub read_hits: AtomicU64,
    pub read_misses: AtomicU64,
    pub write_hits: AtomicU64,
    pub write_misses: AtomicU64,
    pub dirty_hits: AtomicU64,
    pub sequential_bypasses: AtomicU64,
    pub promotions: AtomicU64,
    pub promotions_dropped: AtomicU64,
    pub bytes_read_from_ssd: AtomicU64,
    pub bytes_read_from_hdd: AtomicU64,
    pub bytes_written_to_ssd: AtomicU64,
    pub bytes_written_to_hdd: AtomicU64,
    pub ssd_latency_ewma_us: AtomicU64,
    pub active_iscsi_sessions: AtomicUsize,
}

impl TelemetryCounters {
    fn record_ssd_latency(&self, us: u64) {
        let prev = self.ssd_latency_ewma_us.load(Ordering::Relaxed);
        let next = if prev == 0 { us } else { (prev * 7 + us) / 8 };
        self.ssd_latency_ewma_us.store(next, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy)]
struct PromoTask {
    block: u64,
    pinned: bool,
    freq_hint: u8,
}

#[derive(Default)]
struct PrewarmController {
    status: RwLock<PrewarmStatus>,
    cancel: AtomicBool,
    running: AtomicBool,
    next_job_id: AtomicU64,
    worker: Mutex<Option<JoinHandle<()>>>,
}

pub struct CacheEngine {
    hdd: Arc<dyn BlockDevice>,
    ssd: Arc<dyn CacheStore>,
    service_mode: ServiceMode,
    iscsi_endpoint: String,
    cache_mode: RwLock<CacheMode>,
    block_size: u64,
    read_pool_offset: u64,
    sketch_offset: u64,
    sketch: Arc<FrequencySketch>,
    read_cache: Arc<S3FifoCache>,
    seq_detect: SequentialDetector,
    journal: Arc<WriteBackJournal>,
    rules: Arc<RuleEngine>,
    flusher_ctx: Arc<FlusherContext>,
    flusher: Mutex<Option<TrickleFlusher>>,
    pool: AlignedBufferPool,
    block_versions: Arc<Vec<AtomicU64>>,
    promo_tx: Arc<Mutex<Option<SyncSender<PromoTask>>>>,
    promo_thread: Mutex<Option<JoinHandle<()>>>,
    promo_inflight: Mutex<HashSet<u64>>,
    /// Promotion tasks queued or executing, covering both read-path and post-flush promotions.
    promo_pending: Arc<AtomicUsize>,
    prewarm: PrewarmController,
    telemetry: TelemetryCounters,
    started_at: Instant,
    was_clean_start: bool,
    shut_down: AtomicBool,
    pub iscsi_sessions: AtomicUsize,
}

fn now_unix_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64)
}

impl CacheEngine {
    pub fn new(
        hdd: Arc<dyn BlockDevice>,
        ssd: Arc<dyn CacheStore>,
        cfg: EngineConfig,
    ) -> io::Result<Arc<Self>> {
        let block_size = (cfg.policy.block_size_kb as u64).clamp(16, 64) * 1024;
        let sb_mgr = Arc::new(SuperblockManager::new(ssd.clone()));
        let ssd_cap = ssd.capacity_bytes();

        // Choose a sketch width appropriate for the cache size (up to 512 KiB).
        let sketch_budget = (ssd_cap / 512).clamp(4096, 512 * 1024) as usize;
        let template_sketch = FrequencySketch::with_byte_budget(sketch_budget);
        let sketch_bytes = FrequencySketch::serialized_len(template_sketch.width()) as u64;

        let loaded = sb_mgr.load()?;
        let hdd_fp = hdd.disk_fingerprint();
        let hdd_cap = hdd.capacity_bytes();

        // Check whether an existing superblock belongs to a different target HDD.
        let loaded = match loaded {
            Some(old) => {
                let fp_mismatch =
                    old.hdd_fingerprint != 0 && hdd_fp != 0 && old.hdd_fingerprint != hdd_fp;
                let cap_mismatch = old.hdd_capacity != 0 && old.hdd_capacity != hdd_cap;
                if fp_mismatch || cap_mismatch {
                    let existing_journal = WriteBackJournal::recover(
                        ssd.clone(),
                        old.journal_offset,
                        old.journal_size,
                        old.block_size.max(4096) as u64,
                        old.journal_head,
                        old.flushed_seq,
                    )?;
                    if existing_journal.has_dirty() {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "cache store contains unflushed write-back data for a different target disk; refusing to replay onto the wrong drive",
                        ));
                    }
                    // Clean cache from another disk: safely reformat for the new target disk.
                    None
                } else {
                    Some(old)
                }
            }
            None => None,
        };

        let (mut sb, was_clean_start, journal, sketch) = match loaded {
            Some(old)
                if old.block_size as u64 == block_size
                    && old.store_capacity == ssd_cap =>
            {
                let clean = (old.flags & FLAG_CLEAN_SHUTDOWN) != 0;
                let sketch = if clean && old.sketch_size <= MAX_SKETCH_BYTES {
                    let mut raw = vec![0u8; old.sketch_size as usize];
                    ssd.read_at(old.sketch_offset, &mut raw)?;
                    FrequencySketch::from_bytes(&raw, template_sketch.width())
                        .unwrap_or_else(|| FrequencySketch::new(template_sketch.width()))
                } else {
                    FrequencySketch::new(template_sketch.width())
                };
                let journal = WriteBackJournal::recover(
                    ssd.clone(),
                    old.journal_offset,
                    old.journal_size,
                    block_size,
                    old.journal_head,
                    old.flushed_seq,
                )?;
                (old, clean, journal, sketch)
            }
            _ => {
                let fresh = Superblock::layout(ssd_cap, block_size as u32, 12, sketch_bytes)
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "cache store too small for layout")
                    })?;
                let journal = WriteBackJournal::new(
                    ssd.clone(),
                    fresh.journal_offset,
                    fresh.journal_size,
                    block_size,
                    0,
                    0,
                );
                (fresh, false, journal, template_sketch)
            }
        };

        // Mark unclean while running (read index always starts cold on startup) and stamp HDD identity.
        sb.flags = if cfg.cache_mode == CacheMode::WriteBack { FLAG_WRITE_BACK } else { 0 };
        if hdd_fp != 0 {
            sb.hdd_fingerprint = hdd_fp;
        }
        sb.hdd_capacity = hdd_cap;
        sb_mgr.write(&mut sb)?;

        let read_cache = Arc::new(S3FifoCache::new(
            sb.total_read_slots as usize,
            cfg.policy.probation_ratio_pct,
        ));
        let journal = Arc::new(journal);
        let block_versions: Arc<Vec<AtomicU64>> =
            Arc::new((0..VERSION_STRIPES).map(|_| AtomicU64::new(0)).collect());

        let (promo_tx_raw, promo_rx) = mpsc::sync_channel::<PromoTask>(PROMO_QUEUE_CAP);
        let promo_tx: Arc<Mutex<Option<SyncSender<PromoTask>>>> = Arc::new(Mutex::new(Some(promo_tx_raw)));
        let promo_tx_shared = promo_tx.clone();
        let promo_pending = Arc::new(AtomicUsize::new(0));
        let promo_pending_flush = promo_pending.clone();
        let bv_for_flush = block_versions.clone();
        let flusher_ctx = Arc::new(FlusherContext {
            hdd: hdd.clone(),
            journal: journal.clone(),
            read_cache: read_cache.clone(),
            sb_mgr: sb_mgr.clone(),
            sb_state: Mutex::new(sb.clone()),
            policy: RwLock::new(cfg.policy.clone()),
            block_size,
            fg_reads_in_flight: AtomicUsize::new(0),
            last_fg_read_ns: AtomicU64::new(0),
            paused: AtomicBool::new(cfg.cache_mode == CacheMode::WriteThrough),
            paused_for_fg: AtomicBool::new(false),
            bytes_flushed: AtomicU64::new(0),
            hdd_latency_ewma_us: AtomicU64::new(0),
            flusher_rate_bps: AtomicU64::new(0),
            flush_lock: Mutex::new(()),
            version_bump: Box::new(move |b| {
                bv_for_flush[(b as usize) % VERSION_STRIPES].fetch_add(1, Ordering::SeqCst);
            }),
            promote_after_flush: Box::new(move |b| {
                if let Some(tx) = promo_tx_shared.lock().as_ref() {
                    // Count before sending so the promoter can never decrement first.
                    promo_pending_flush.fetch_add(1, Ordering::SeqCst);
                    if tx.try_send(PromoTask { block: b, pinned: false, freq_hint: 2 }).is_err() {
                        promo_pending_flush.fetch_sub(1, Ordering::SeqCst);
                    }
                }
            }),
        });

        let flusher = TrickleFlusher::start(flusher_ctx.clone(), cfg.fg_idle_gap)?;

        let engine = Arc::new(CacheEngine {
            hdd,
            ssd,
            service_mode: cfg.service_mode,
            iscsi_endpoint: cfg.iscsi_endpoint,
            cache_mode: RwLock::new(cfg.cache_mode),
            block_size,
            read_pool_offset: sb.read_pool_offset,
            sketch_offset: sb.sketch_offset,
            sketch: Arc::new(sketch),
            read_cache,
            seq_detect: SequentialDetector::new(),
            journal,
            rules: {
                let re = RuleEngine::new();
                re.set_sandbox_mode(cfg.service_mode == ServiceMode::Sandbox);
                Arc::new(re)
            },
            flusher_ctx,
            flusher: Mutex::new(Some(flusher)),
            pool: AlignedBufferPool::new(32, block_size as usize),
            block_versions,
            promo_tx,
            promo_thread: Mutex::new(None),
            promo_inflight: Mutex::new(HashSet::new()),
            promo_pending,
            prewarm: PrewarmController::default(),
            telemetry: TelemetryCounters::default(),
            started_at: Instant::now(),
            was_clean_start,
            shut_down: AtomicBool::new(false),
            iscsi_sessions: AtomicUsize::new(0),
        });

        let eng_w = Arc::downgrade(&engine);
        let pt = std::thread::Builder::new().name("owc-promoter".into()).spawn(move || {
            while let Ok(task) = promo_rx.recv() {
                if let Some(eng) = eng_w.upgrade() {
                    if eng.shut_down.load(Ordering::SeqCst) {
                        break;
                    }
                    let _ = eng.promote_block(task.block, task.freq_hint, task.pinned);
                    eng.promo_inflight.lock().remove(&task.block);
                    eng.promo_pending.fetch_sub(1, Ordering::SeqCst);
                } else {
                    break;
                }
            }
        })?;
        *engine.promo_thread.lock() = Some(pt);
        Ok(engine)
    }

    pub fn hdd_capacity(&self) -> u64 {
        self.hdd.capacity_bytes()
    }
    pub fn sector_size(&self) -> u32 {
        self.hdd.sector_size()
    }
    pub fn block_size(&self) -> u64 {
        self.block_size
    }
    pub fn was_clean_start(&self) -> bool {
        self.was_clean_start
    }

    /// Blocks until no asynchronous read-cache promotions are queued or in flight, or until
    /// `timeout` elapses. Returns `true` once idle. Lets tests and tooling observe a settled cache
    /// state deterministically instead of sleeping for a fixed interval.
    pub fn wait_promotions_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.promo_pending.load(Ordering::SeqCst) == 0 {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    pub fn rules(&self) -> &Arc<RuleEngine> {
        &self.rules
    }
    pub fn cache_mode(&self) -> CacheMode {
        *self.cache_mode.read()
    }
    pub fn hdd_device(&self) -> &Arc<dyn BlockDevice> {
        &self.hdd
    }
    pub fn ssd_store(&self) -> &Arc<dyn CacheStore> {
        &self.ssd
    }

    fn version_of(&self, block: u64) -> u64 {
        self.block_versions[(block as usize) % VERSION_STRIPES].load(Ordering::SeqCst)
    }

    fn bump_version(&self, block: u64) {
        self.block_versions[(block as usize) % VERSION_STRIPES].fetch_add(1, Ordering::SeqCst);
    }

    fn slot_offset(&self, slot: u32) -> u64 {
        self.read_pool_offset + slot as u64 * self.block_size
    }

    fn enqueue_promo(&self, block: u64, freq_hint: u8, pinned: bool) {
        if self.shut_down.load(Ordering::Relaxed) {
            return;
        }
        {
            let mut inf = self.promo_inflight.lock();
            if !inf.insert(block) {
                return;
            }
        }
        let tx = self.promo_tx.lock();
        if let Some(s) = tx.as_ref() {
            self.promo_pending.fetch_add(1, Ordering::SeqCst);
            if s.try_send(PromoTask { block, pinned, freq_hint }).is_ok() {
                return;
            }
            self.promo_pending.fetch_sub(1, Ordering::SeqCst);
        }
        self.promo_inflight.lock().remove(&block);
        self.telemetry.promotions_dropped.fetch_add(1, Ordering::Relaxed);
    }

    fn promote_block(&self, block: u64, freq_hint: u8, pinned: bool) -> io::Result<()> {
        if self.read_cache.contains(block) {
            return Ok(());
        }
        let off = block * self.block_size;
        if off >= self.hdd.capacity_bytes() {
            return Ok(());
        }
        let valid_len = ((self.hdd.capacity_bytes() - off).min(self.block_size)) as usize;
        let ver_before = self.version_of(block);

        // Do not promote a block that currently has dirty overlays in the journal.
        if !self.journal.snapshot_overlays(off, valid_len as u64)?.is_empty() {
            return Ok(());
        }

        let mut buf = self.pool.acquire();
        self.hdd.read_at(off, &mut buf[..valid_len])?;
        if valid_len < self.block_size as usize {
            buf[valid_len..].fill(0);
        }
        self.telemetry.bytes_read_from_hdd.fetch_add(valid_len as u64, Ordering::Relaxed);

        let Some(res) = self.read_cache.reserve(block, freq_hint, pinned) else {
            return Ok(());
        };
        let t0 = Instant::now();
        if let Err(e) = self.ssd.write_at(self.slot_offset(res.slot), &buf) {
            self.read_cache.release(res.slot);
            return Err(e);
        }
        self.telemetry.record_ssd_latency(t0.elapsed().as_micros() as u64);
        self.telemetry.bytes_written_to_ssd.fetch_add(self.block_size, Ordering::Relaxed);

        let committed = self.read_cache.commit(block, res, pinned, || {
            self.version_of(block) == ver_before
                && self.journal.snapshot_overlays(off, valid_len as u64).map_or(false, |v| v.is_empty())
        });
        if committed {
            self.telemetry.promotions.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Reads `buf.len()` bytes starting at `offset` using the strict 3-tier lookup:
    /// 1) Write-back journal overlays, 2) SSD read cache pool, 3) HDD.
    pub fn read(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        if offset.checked_add(buf.len() as u64).map_or(true, |e| e > self.hdd.capacity_bytes()) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "read beyond disk capacity"));
        }
        struct FgGuard<'a>(&'a FlusherContext);
        impl Drop for FgGuard<'_> {
            fn drop(&mut self) {
                self.0.last_fg_read_ns.store(now_unix_ns(), Ordering::Relaxed);
                self.0.fg_reads_in_flight.fetch_sub(1, Ordering::Relaxed);
            }
        }
        self.flusher_ctx.fg_reads_in_flight.fetch_add(1, Ordering::Relaxed);
        let _fg_guard = FgGuard(&self.flusher_ctx);

        let stream = self.seq_detect.observe(offset, buf.len() as u64);
        let policy = self.flusher_ctx.policy.read().clone();
        let rule = self.rules.action_for(offset, buf.len() as u64);

        let total_read = self.telemetry.bytes_read_from_ssd.load(Ordering::Relaxed)
            + self.telemetry.bytes_read_from_hdd.load(Ordering::Relaxed);
        if self.sketch.should_decay(total_read, policy.decay_interval_gb) {
            self.sketch.halve();
        }

        // 1. Snapshot journal overlays FIRST (strict 3-tier consistency).
        let overlays = self.journal.snapshot_overlays(offset, buf.len() as u64)?;
        let full_dirty_cover = if overlays.is_empty() {
            false
        } else {
            let mut spans: Vec<(u64, u64)> = overlays
                .iter()
                .map(|(os, od)| (*os, *os + od.len() as u64))
                .collect();
            spans.sort_unstable();
            let mut covered = offset;
            for (s, e) in spans {
                if s <= covered {
                    covered = covered.max(e);
                } else {
                    break;
                }
            }
            covered >= offset + buf.len() as u64
        };

        if full_dirty_cover {
            self.telemetry.dirty_hits.fetch_add(1, Ordering::Relaxed);
            self.telemetry.read_hits.fetch_add(1, Ordering::Relaxed);
            self.telemetry.bytes_read_from_ssd.fetch_add(buf.len() as u64, Ordering::Relaxed);
            for (os, od) in overlays {
                let s = (os - offset) as usize;
                let e = (s + od.len()).min(buf.len());
                buf[s..e].copy_from_slice(&od[..e - s]);
            }
            return Ok(());
        }

        // 2 & 3. Read base blocks from SSD read cache or HDD.
        let bs = self.block_size;
        let first_block = offset / bs;
        let last_block = (offset + buf.len() as u64 - 1) / bs;
        let mut scratch = self.pool.acquire();

        for b in first_block..=last_block {
            let block_start = b * bs;
            let copy_start = offset.max(block_start);
            let copy_end = (offset + buf.len() as u64).min(block_start + bs);
            let dst_off = (copy_start - offset) as usize;
            let in_block = (copy_start - block_start) as usize;
            let n = (copy_end - copy_start) as usize;

            let freq = self.sketch.increment(b);
            let mut hit_ok = false;

            if let Some((slot, gen)) = self.read_cache.lookup_hit(b) {
                let t0 = Instant::now();
                if self.ssd.read_at(self.slot_offset(slot), &mut scratch).is_ok()
                    && self.read_cache.gen_matches(slot, gen)
                {
                    self.telemetry.record_ssd_latency(t0.elapsed().as_micros() as u64);
                    buf[dst_off..dst_off + n].copy_from_slice(&scratch[in_block..in_block + n]);
                    self.telemetry.read_hits.fetch_add(1, Ordering::Relaxed);
                    self.telemetry.bytes_read_from_ssd.fetch_add(n as u64, Ordering::Relaxed);
                    hit_ok = true;
                }
            }

            if !hit_ok {
                self.telemetry.read_misses.fetch_add(1, Ordering::Relaxed);
                let io_t = Instant::now();
                self.hdd.read_at(copy_start, &mut buf[dst_off..dst_off + n])?;
                self.flusher_ctx.record_hdd_latency_us(io_t.elapsed().as_micros() as u64);
                self.telemetry.bytes_read_from_hdd.fetch_add(n as u64, Ordering::Relaxed);

                let block_rule = self.rules.action_for(block_start, bs);
                if should_cache_read(stream, freq, &policy, block_rule) {
                    self.enqueue_promo(b, freq, block_rule == RuleAction::Pin);
                } else {
                    self.telemetry.sequential_bypasses.fetch_add(1, Ordering::Relaxed);
                }
            }
        }

        // Apply any partial dirty overlays on top of the base blocks.
        if !overlays.is_empty() {
            self.telemetry.dirty_hits.fetch_add(1, Ordering::Relaxed);
            for (os, od) in overlays {
                let s = (os - offset) as usize;
                let e = (s + od.len()).min(buf.len());
                buf[s..e].copy_from_slice(&od[..e - s]);
            }
        }

        // Optional sequential read-ahead (async, dropped under pressure).
        let ra = readahead_blocks(stream, &policy, rule);
        if ra > 0 {
            let max_block = self.hdd.capacity_bytes() / bs;
            for i in 1..=ra as u64 {
                let nb = last_block + i;
                if nb >= max_block {
                    break;
                }
                if !self.read_cache.contains(nb) {
                    let br = self.rules.action_for(nb * bs, bs);
                    if br != RuleAction::Exclude {
                        self.enqueue_promo(nb, 2, br == RuleAction::Pin);
                    }
                }
            }
        }

        Ok(())
    }

    pub fn write(&self, offset: u64, data: &[u8], fua: bool) -> io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        if offset.checked_add(data.len() as u64).map_or(true, |e| e > self.hdd.capacity_bytes()) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "write beyond disk capacity"));
        }
        let b0 = offset / self.block_size;
        let b1 = (offset + data.len() as u64 - 1) / self.block_size;

        match self.cache_mode() {
            CacheMode::WriteThrough => {
                // Invalidate before acknowledging; bump version first to fence concurrent promotions.
                for b in b0..=b1 {
                    self.bump_version(b);
                    if self.read_cache.invalidate(b) {
                        self.telemetry.write_hits.fetch_add(1, Ordering::Relaxed);
                    } else {
                        self.telemetry.write_misses.fetch_add(1, Ordering::Relaxed);
                    }
                }
                let t0 = Instant::now();
                self.hdd.write_at(offset, data)?;
                if fua {
                    self.hdd.flush()?;
                }
                self.flusher_ctx.record_hdd_latency_us(t0.elapsed().as_micros() as u64);
                self.telemetry.bytes_written_to_hdd.fetch_add(data.len() as u64, Ordering::Relaxed);
                // Re-invalidate after write in case a promotion raced past version check.
                for b in b0..=b1 {
                    self.bump_version(b);
                    self.read_cache.invalidate(b);
                }
                Ok(())
            }
            CacheMode::WriteBack => {
                let max_dirty = self.flusher_ctx.policy.read().max_dirty_bytes;
                let max_chunk = self.journal.max_data_len();
                let mut pos = 0usize;
                while pos < data.len() {
                    let take = (data.len() - pos).min(max_chunk);
                    let chunk = &data[pos..pos + take];
                    let chunk_off = offset + pos as u64;

                    while self.journal.dirty_bytes() >= max_dirty {
                        if !self.flusher_ctx.flush_one_batch(512 * 1024, false)? {
                            break;
                        }
                    }

                    loop {
                        match self.journal.append(chunk_off, chunk) {
                            Ok(_) => break,
                            Err(e) if WriteBackJournal::is_full_error(&e) => {
                                if !self.flusher_ctx.flush_one_batch(512 * 1024, false)? {
                                    return Err(e);
                                }
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    pos += take;
                }
                self.telemetry.bytes_written_to_ssd.fetch_add(data.len() as u64, Ordering::Relaxed);
                self.telemetry.write_hits.fetch_add(1, Ordering::Relaxed);
                for b in b0..=b1 {
                    self.bump_version(b);
                    self.read_cache.invalidate(b);
                }
                if fua {
                    let t0 = Instant::now();
                    self.ssd.flush()?;
                    self.telemetry.record_ssd_latency(t0.elapsed().as_micros() as u64);
                }
                if let Some(f) = self.flusher.lock().as_ref() {
                    f.notify();
                }
                Ok(())
            }
        }
    }

    /// SCSI `UNMAP` handler: discards any pending write-back journal overlays covering `ranges`
    /// (`(byte_offset, byte_len)`) so cancelled file copies and deleted files are not needlessly
    /// flushed to the HDD, and invalidates matching blocks from the SSD read cache.
    ///
    /// Returns the number of dirty write-back bytes discarded.
    pub fn unmap(&self, ranges: &[(u64, u64)]) -> io::Result<u64> {
        let cap = self.hdd.capacity_bytes();
        let mut valid: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
        for &(offset, len) in ranges {
            if len == 0 {
                continue;
            }
            if offset.checked_add(len).map_or(true, |e| e > cap) {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "unmap beyond disk capacity"));
            }
            valid.push((offset, len));
        }
        if valid.is_empty() {
            return Ok(0);
        }

        // Discard pending dirty journal overlays first so the flusher skips writing freed blocks.
        let discarded = self.journal.discard_ranges(&valid);

        // Fence concurrent promotions and drop cached read blocks covering the unmapped ranges.
        let bs = self.block_size;
        let inflight_blocks: Vec<u64> = {
            let inf = self.promo_inflight.lock();
            if inf.is_empty() {
                Vec::new()
            } else {
                inf.iter().copied().collect()
            }
        };
        for &(offset, len) in &valid {
            let b0 = offset / bs;
            let b1 = (offset + len - 1) / bs;
            for &b in &inflight_blocks {
                if b >= b0 && b <= b1 {
                    self.bump_version(b);
                }
            }
            self.read_cache.invalidate_range(b0, b1, |b| self.bump_version(b));
        }

        // Wake the flusher if we discarded dirty overlays so it can promptly reclaim journal ring
        // space (with zero HDD writes when whole batches were discarded).
        if discarded > 0 {
            if let Some(f) = self.flusher.lock().as_ref() {
                f.notify();
            }
        }
        Ok(discarded)
    }

    /// SCSI `SYNCHRONIZE CACHE` handler: in write-through flushes HDD; in write-back flushes SSD journal.
    pub fn sync_cache(&self) -> io::Result<()> {
        match self.cache_mode() {
            CacheMode::WriteThrough => self.hdd.flush(),
            CacheMode::WriteBack => self.ssd.flush(),
        }
    }

    /// Drains the entire write-back journal to the HDD cleanly.
    pub fn flush_all_dirty(&self) -> io::Result<()> {
        self.flusher_ctx.flush_all()?;
        self.hdd.flush()
    }

    pub fn set_policy(&self, mut policy: EnginePolicy) -> WorkloadProfile {
        policy.block_size_kb = (self.block_size / 1024) as u32;
        self.read_cache.set_probation_pct(policy.probation_ratio_pct);
        let p = policy.detect_profile();
        *self.flusher_ctx.policy.write() = policy;
        p
    }

    pub fn set_profile(&self, profile: WorkloadProfile) -> EnginePolicy {
        let mut pol = EnginePolicy::for_profile(profile);
        pol.block_size_kb = (self.block_size / 1024) as u32;
        self.read_cache.set_probation_pct(pol.probation_ratio_pct);
        *self.flusher_ctx.policy.write() = pol.clone();
        pol
    }

    pub fn policy(&self) -> (WorkloadProfile, EnginePolicy) {
        let pol = self.flusher_ctx.policy.read().clone();
        (pol.detect_profile(), pol)
    }

    pub fn set_cache_mode(&self, mode: CacheMode) -> io::Result<()> {
        if mode == *self.cache_mode.read() {
            return Ok(());
        }
        if mode == CacheMode::WriteThrough {
            self.flush_all_dirty()?;
            self.flusher_ctx.paused.store(true, Ordering::Relaxed);
        } else {
            self.flusher_ctx.paused.store(false, Ordering::Relaxed);
            if let Some(f) = self.flusher.lock().as_ref() {
                f.notify();
            }
        }
        *self.cache_mode.write() = mode;
        let mut sb = self.flusher_ctx.sb_state.lock();
        sb.flags = (sb.flags & !FLAG_WRITE_BACK)
            | if mode == CacheMode::WriteBack { FLAG_WRITE_BACK } else { 0 };
        self.flusher_ctx.sb_mgr.write(&mut sb)
    }

    pub fn reset_cache(&self) -> io::Result<()> {
        self.prewarm.cancel.store(true, Ordering::SeqCst);
        if let Some(t) = self.prewarm.worker.lock().take() {
            let _ = t.join();
        }
        self.flush_all_dirty()?;
        self.read_cache.clear();
        self.journal.reset_empty();
        let mut sb = self.flusher_ctx.sb_state.lock();
        sb.journal_head = self.journal.head_l();
        self.flusher_ctx.sb_mgr.write(&mut sb)
    }

    pub fn add_rule(&self, kind: CacheRuleKind) -> CacheRule {
        self.rules.add_rule(kind)
    }
    pub fn remove_rule(&self, id: u64) -> bool {
        self.rules.remove_rule(id)
    }
    pub fn list_rules(&self) -> Vec<CacheRule> {
        self.rules.list_rules()
    }

    /// Returns a snapshot of the current or most recent pre-warming job.
    pub fn prewarm_status(&self) -> PrewarmStatus {
        self.prewarm.status.read().clone()
    }

    /// Requests cancellation of an active pre-warming job. Any blocks already promoted stay cached.
    /// Returns `true` if a pre-warm job was actively running.
    pub fn cancel_prewarm(&self) -> bool {
        if self.prewarm.running.load(Ordering::SeqCst) {
            self.prewarm.cancel.store(true, Ordering::SeqCst);
            true
        } else {
            false
        }
    }

    fn is_prewarm_cancelled(&self) -> bool {
        self.prewarm.cancel.load(Ordering::Relaxed) || self.shut_down.load(Ordering::Relaxed)
    }

    /// Validates `folder` synchronously and starts an asynchronous background pre-warming job.
    ///
    /// - Uses free cache slots first, then replaces only lower-priority cached data (cold probation ->
    ///   idle main -> mildly warm main for Tier 0/1 high-priority files).
    /// - Strictly protects pinned folders (`PinFolder`), actively hot blocks (`freq >= 2`), and blocks
    ///   warmed by the current pre-warm job (never self-evicts/thrashes).
    /// - Respects `Exclude` and `Pin` rules, ranks files by HDD seek-avoidance efficiency, and reads
    ///   selected blocks in LBA-sorted 1 MiB sequential batches.
    pub fn start_prewarm(self: &Arc<Self>, folder: &str) -> io::Result<PrewarmStatus> {
        if self.shut_down.load(Ordering::SeqCst) {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "cache engine is shutting down"));
        }
        let trimmed = folder.trim().to_string();
        let source = self.rules.resolve_prewarm_source(&trimmed)?;

        if self
            .prewarm
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "a pre-warm is already in progress",
            ));
        }

        // Reap any previous finished worker handle before launching a new one.
        if let Some(prev) = self.prewarm.worker.lock().take() {
            let _ = prev.join();
        }

        let job_id = self.prewarm.next_job_id.fetch_add(1, Ordering::SeqCst) + 1;
        let job_start_ticket = self.read_cache.current_ticket();
        if self.read_cache.prewarm_slot_budget(job_start_ticket).high_priority_total() == 0 {
            let status = PrewarmStatus {
                job_id,
                phase: PrewarmPhase::CacheFull,
                folder: trimmed,
                capped_by_capacity: true,
                ..Default::default()
            };
            *self.prewarm.status.write() = status.clone();
            self.prewarm.running.store(false, Ordering::SeqCst);
            return Ok(status);
        }

        self.prewarm.cancel.store(false, Ordering::SeqCst);
        let initial = PrewarmStatus {
            job_id,
            phase: PrewarmPhase::Scanning,
            folder: trimmed.clone(),
            ..Default::default()
        };
        *self.prewarm.status.write() = initial.clone();

        let eng = Arc::clone(self);
        match std::thread::Builder::new().name("owc-prewarm".into()).spawn(move || {
            struct RunningGuard<'a>(&'a AtomicBool);
            impl Drop for RunningGuard<'_> {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::SeqCst);
                }
            }
            let _guard = RunningGuard(&eng.prewarm.running);
            let _ = eng.execute_prewarm_job(job_id, job_start_ticket, trimmed, source);
        }) {
            Ok(handle) => {
                *self.prewarm.worker.lock() = Some(handle);
                Ok(initial)
            }
            Err(e) => {
                self.prewarm.running.store(false, Ordering::SeqCst);
                let mut st = self.prewarm.status.write();
                st.phase = PrewarmPhase::Failed;
                st.error = Some(e.to_string());
                Err(e)
            }
        }
    }

    /// Synchronous paced pre-warming of a folder (primarily used by tests and direct engine callers).
    /// Uses the same priority-aware, efficiency-ranked, LBA-sorted batch planner as [`Self::start_prewarm`].
    pub fn prewarm_folder(&self, folder: &str) -> io::Result<u64> {
        let trimmed = folder.trim().to_string();
        let source = self.rules.resolve_prewarm_source(&trimmed)?;
        if self
            .prewarm
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "a pre-warm is already in progress",
            ));
        }
        struct RunningGuard<'a>(&'a AtomicBool);
        impl Drop for RunningGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        let _guard = RunningGuard(&self.prewarm.running);
        let job_id = self.prewarm.next_job_id.fetch_add(1, Ordering::SeqCst) + 1;
        let job_start_ticket = self.read_cache.current_ticket();
        self.prewarm.cancel.store(false, Ordering::SeqCst);
        *self.prewarm.status.write() = PrewarmStatus {
            job_id,
            phase: PrewarmPhase::Scanning,
            folder: trimmed.clone(),
            ..Default::default()
        };
        Ok(self.execute_prewarm_job(job_id, job_start_ticket, trimmed, source))
    }

    fn execute_prewarm_job(
        &self,
        job_id: u64,
        job_start_ticket: u64,
        folder: String,
        source: PrewarmSource,
    ) -> u64 {
        let bs = self.block_size;
        let max_block = self.hdd.capacity_bytes().div_ceil(bs);
        let budget = self.read_cache.prewarm_slot_budget(job_start_ticket);
        let high_prio_cap = budget.high_priority_total();
        let std_cap = budget.standard_total();

        if high_prio_cap == 0 {
            *self.prewarm.status.write() = PrewarmStatus {
                job_id,
                phase: PrewarmPhase::CacheFull,
                folder,
                capped_by_capacity: true,
                ..Default::default()
            };
            return 0;
        }

        // Map: block -> (pinned, high_priority)
        let mut planned_map: HashMap<u64, (bool, bool)> = HashMap::new();
        let mut already_cached_set: HashSet<u64> = HashSet::new();
        let files_scanned;
        let mut files_selected = 0u64;
        let mut files_skipped = 0u64;
        let mut folder_candidate_bytes = 0u64;
        let mut capped_by_capacity = false;

        match source {
            PrewarmSource::Virtual { extents } => {
                // Collect unique non-excluded blocks, separating already-cached vs uncached.
                let mut uncached: Vec<(u64, bool, u8)> = Vec::new();
                let mut seen: HashSet<u64> = HashSet::new();
                for (start, len) in extents {
                    if self.is_prewarm_cancelled() {
                        let mut st = self.prewarm.status.write();
                        st.phase = PrewarmPhase::Cancelled;
                        return 0;
                    }
                    if len == 0 {
                        continue;
                    }
                    let b0 = start / bs;
                    let b1 = (start.saturating_add(len - 1)) / bs;
                    for b in b0..=b1 {
                        if b >= max_block || !seen.insert(b) {
                            continue;
                        }
                        let action = self.rules.action_for(b * bs, bs);
                        if action == RuleAction::Exclude {
                            continue;
                        }
                        folder_candidate_bytes = folder_candidate_bytes.saturating_add(bs);
                        if self.read_cache.contains(b) {
                            already_cached_set.insert(b);
                            continue;
                        }
                        let pinned = action == RuleAction::Pin;
                        let freq = self.sketch.estimate(b);
                        uncached.push((b, pinned, freq));
                    }
                }
                // Prioritize pinned blocks first, then historically hotter blocks from sketch.
                uncached.sort_unstable_by(|a, b| {
                    b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)).then_with(|| a.0.cmp(&b.0))
                });
                for (b, pinned, _) in uncached {
                    let cap = if pinned { high_prio_cap } else { std_cap };
                    if planned_map.len() < cap {
                        planned_map.insert(b, (pinned, pinned));
                    } else {
                        capped_by_capacity = true;
                    }
                }
                files_scanned = 1;
                files_selected = if planned_map.is_empty() && already_cached_set.is_empty() { 0 } else { 1 };
            }
            PrewarmSource::Real { path, part_offset, cluster_size } => {
                let matcher = self.rules.path_rule_matcher();
                let scan = scan_prewarm_candidates(
                    &path,
                    &matcher,
                    &self.prewarm.cancel,
                    |scanned, excluded| {
                        let mut st = self.prewarm.status.write();
                        st.files_scanned = scanned;
                        st.files_skipped = excluded;
                    },
                );
                if scan.cancelled || self.is_prewarm_cancelled() {
                    let mut st = self.prewarm.status.write();
                    st.files_scanned = scan.files_scanned;
                    st.files_skipped = scan.files_excluded;
                    st.phase = PrewarmPhase::Cancelled;
                    return 0;
                }
                files_scanned = scan.files_scanned;
                files_skipped = scan.files_excluded;
                folder_candidate_bytes = scan.total_candidate_bytes;
                {
                    let mut st = self.prewarm.status.write();
                    st.files_scanned = files_scanned;
                    st.files_skipped = files_skipped;
                    st.folder_candidate_bytes = folder_candidate_bytes;
                }

                // Pack files in efficiency order (Tier 0 Pinned -> Tier 1 small/seek-heavy ->
                // Tier 2 medium -> Tier 3 large/streaming).
                // Tier 0/1 can reclaim free + cold + mildly warm slots; Tier 2/3 only free + cold.
                for file in &scan.files {
                    if self.is_prewarm_cancelled() {
                        let mut st = self.prewarm.status.write();
                        st.files_selected = files_selected;
                        st.files_skipped = files_skipped;
                        st.phase = PrewarmPhase::Cancelled;
                        return 0;
                    }
                    let is_high_prio = file.tier <= 1;
                    let file_budget = if is_high_prio { high_prio_cap } else { std_cap };
                    let remaining = file_budget.saturating_sub(planned_map.len());
                    if remaining == 0 {
                        files_skipped += 1;
                        capped_by_capacity = true;
                        continue;
                    }
                    // Fast pre-check before querying NTFS extents: skip oversized files when we
                    // already packed higher-priority files so smaller files can still fit.
                    let est_blocks = file.size_bytes.div_ceil(bs) as usize;
                    if est_blocks > remaining && !planned_map.is_empty() {
                        files_skipped += 1;
                        capped_by_capacity = true;
                        continue;
                    }
                    let Ok(extents) = query_file_extents(&file.path, cluster_size) else {
                        files_skipped += 1;
                        continue;
                    };
                    let mut file_blocks: Vec<(u64, bool)> = Vec::new();
                    let mut file_had_cached = false;
                    for (vol_off, len) in extents {
                        if len == 0 {
                            continue;
                        }
                        let disk_off = vol_off.saturating_add(part_offset);
                        let b0 = disk_off / bs;
                        let b1 = (disk_off.saturating_add(len - 1)) / bs;
                        for b in b0..=b1 {
                            if b >= max_block {
                                break;
                            }
                            let action = self.rules.action_for(b * bs, bs);
                            if action == RuleAction::Exclude {
                                continue;
                            }
                            if self.read_cache.contains(b) {
                                already_cached_set.insert(b);
                                file_had_cached = true;
                                continue;
                            }
                            let pinned = file.pinned || action == RuleAction::Pin;
                            if let Some((existing_pin, existing_hi)) = planned_map.get_mut(&b) {
                                *existing_pin |= pinned;
                                *existing_hi |= is_high_prio || pinned;
                                continue;
                            }
                            file_blocks.push((b, pinned));
                        }
                    }
                    file_blocks.sort_unstable_by_key(|&(b, _)| b);
                    file_blocks.dedup_by(|a, b| {
                        if a.0 == b.0 {
                            b.1 |= a.1;
                            true
                        } else {
                            false
                        }
                    });
                    if file_blocks.is_empty() {
                        if file_had_cached {
                            files_selected += 1;
                        }
                        continue;
                    }
                    if file_blocks.len() > remaining && !planned_map.is_empty() {
                        files_skipped += 1;
                        capped_by_capacity = true;
                        continue;
                    }
                    if file_blocks.len() > remaining {
                        // First/only candidate file is larger than available budget: warm its
                        // leading blocks up to the budget rather than warming nothing.
                        file_blocks.truncate(remaining);
                        capped_by_capacity = true;
                    }
                    for (b, pinned) in file_blocks {
                        planned_map.insert(b, (pinned, is_high_prio || pinned));
                    }
                    files_selected += 1;
                }
            }
        }

        // Sort planned blocks in ascending LBA order so HDD reads sweep monotonically (elevator order).
        let mut planned: Vec<(u64, bool, bool)> =
            planned_map.into_iter().map(|(b, (pin, hi))| (b, pin, hi)).collect();
        planned.sort_unstable_by_key(|&(b, _, _)| b);

        let total_bytes = planned.len() as u64 * bs;
        let already_cached_bytes = already_cached_set.len() as u64 * bs;
        {
            let mut st = self.prewarm.status.write();
            st.phase = PrewarmPhase::Warming;
            st.files_scanned = files_scanned;
            st.files_selected = files_selected;
            st.files_skipped = files_skipped;
            st.total_bytes = total_bytes;
            st.already_cached_bytes = already_cached_bytes;
            st.folder_candidate_bytes = folder_candidate_bytes;
            st.capped_by_capacity = capped_by_capacity;
        }

        if planned.is_empty() {
            let mut st = self.prewarm.status.write();
            st.phase = if capped_by_capacity {
                PrewarmPhase::CacheFull
            } else {
                PrewarmPhase::Completed
            };
            return 0;
        }

        let mut run_buf = AlignedBuffer::new(PREWARM_BATCH_BLOCKS * bs as usize);
        let mut ver_buf = [0u64; PREWARM_BATCH_BLOCKS];
        let mut evict_cursor = PrewarmEvictCursor::default();
        let mut blocks_warmed = 0u64;
        let mut blocks_replaced = 0u64;
        let mut idx = 0usize;
        let mut hit_capacity_limit = false;

        while idx < planned.len() {
            if self.is_prewarm_cancelled() {
                let mut st = self.prewarm.status.write();
                st.phase = PrewarmPhase::Cancelled;
                return blocks_warmed;
            }

            // Yield to active foreground reads so user I/O never stalls.
            while self.flusher_ctx.fg_reads_in_flight.load(Ordering::Relaxed) > 0 {
                if self.is_prewarm_cancelled() {
                    let mut st = self.prewarm.status.write();
                    st.phase = PrewarmPhase::Cancelled;
                    return blocks_warmed;
                }
                std::thread::sleep(Duration::from_millis(5));
            }

            // Stop BEFORE reading from HDD if no free or lower-priority reclaimable slots remain.
            if evict_cursor.all_exhausted() && self.read_cache.free_slots() == 0 {
                hit_capacity_limit = true;
                break;
            }

            let (run_start, _, first_hi) = planned[idx];
            if self.read_cache.contains(run_start) {
                idx += 1;
                continue;
            }
            if !first_hi && evict_cursor.cold_exhausted() && self.read_cache.free_slots() == 0 {
                hit_capacity_limit = true;
                idx += 1;
                continue;
            }

            // Coalesce up to PREWARM_BATCH_BLOCKS contiguous eligible blocks into one sequential HDD read.
            let mut run_len = 1usize;
            while run_len < PREWARM_BATCH_BLOCKS && idx + run_len < planned.len() {
                let (next_b, _, next_hi) = planned[idx + run_len];
                if next_b != run_start + run_len as u64 || self.read_cache.contains(next_b) {
                    break;
                }
                if !next_hi && evict_cursor.cold_exhausted() && self.read_cache.free_slots() == 0 {
                    break;
                }
                run_len += 1;
            }

            for k in 0..run_len {
                ver_buf[k] = self.version_of(run_start + k as u64);
            }

            let start_off = run_start * bs;
            let raw_len = (run_len as u64) * bs;
            let valid_len = self.hdd.capacity_bytes().saturating_sub(start_off).min(raw_len) as usize;
            if valid_len == 0 {
                idx += run_len;
                continue;
            }

            let hdd_t0 = Instant::now();
            if let Err(e) = self.hdd.read_at(start_off, &mut run_buf[..valid_len]) {
                let mut st = self.prewarm.status.write();
                st.phase = PrewarmPhase::Failed;
                st.error = Some(e.to_string());
                return blocks_warmed;
            }
            self.flusher_ctx.record_hdd_latency_us(hdd_t0.elapsed().as_micros() as u64);
            self.telemetry.bytes_read_from_hdd.fetch_add(valid_len as u64, Ordering::Relaxed);
            if valid_len < raw_len as usize {
                run_buf[valid_len..raw_len as usize].fill(0);
            }

            let mut stop_all = false;
            for k in 0..run_len {
                if self.is_prewarm_cancelled() {
                    let mut st = self.prewarm.status.write();
                    st.phase = PrewarmPhase::Cancelled;
                    return blocks_warmed;
                }
                let (b, pinned, high_priority) = planned[idx + k];
                if self.read_cache.contains(b) {
                    continue;
                }
                let off = b * bs;
                let block_valid = self.hdd.capacity_bytes().saturating_sub(off).min(bs);
                if block_valid == 0 {
                    continue;
                }
                // Never promote a block that currently has dirty overlays in the write-back journal.
                if !self.journal.snapshot_overlays(off, block_valid).map_or(true, |v| v.is_empty()) {
                    continue;
                }
                // Priority-aware reservation: uses free slots first, then cold probation/main,
                // then mildly warm (only for Tier 0/1). Never touches pinned, freq >= 2, or current job.
                let Some((res, evicted)) = self.read_cache.reserve_for_prewarm(
                    b,
                    2,
                    pinned,
                    job_start_ticket,
                    high_priority,
                    &mut evict_cursor,
                ) else {
                    hit_capacity_limit = true;
                    if high_priority || evict_cursor.all_exhausted() {
                        stop_all = true;
                        break;
                    }
                    continue;
                };
                let slice_start = k * bs as usize;
                let slice_end = slice_start + bs as usize;
                let ssd_t0 = Instant::now();
                if let Err(e) = self.ssd.write_at(self.slot_offset(res.slot), &run_buf[slice_start..slice_end]) {
                    self.read_cache.release(res.slot);
                    let mut st = self.prewarm.status.write();
                    st.phase = PrewarmPhase::Failed;
                    st.error = Some(e.to_string());
                    return blocks_warmed;
                }
                self.telemetry.record_ssd_latency(ssd_t0.elapsed().as_micros() as u64);
                self.telemetry.bytes_written_to_ssd.fetch_add(bs, Ordering::Relaxed);

                let ver_before = ver_buf[k];
                let committed = self.read_cache.commit(b, res, pinned, || {
                    self.version_of(b) == ver_before
                        && self.journal.snapshot_overlays(off, block_valid).map_or(false, |v| v.is_empty())
                });
                if committed {
                    self.telemetry.promotions.fetch_add(1, Ordering::Relaxed);
                    blocks_warmed += 1;
                    if evicted {
                        blocks_replaced += 1;
                    }
                }
            }

            {
                let mut st = self.prewarm.status.write();
                st.warmed_bytes = blocks_warmed * bs;
                st.replaced_bytes = blocks_replaced * bs;
                if hit_capacity_limit {
                    st.capped_by_capacity = true;
                }
            }

            if stop_all {
                break;
            }
            idx += run_len;
        }

        let mut st = self.prewarm.status.write();
        st.warmed_bytes = blocks_warmed * bs;
        st.replaced_bytes = blocks_replaced * bs;
        if hit_capacity_limit {
            st.capped_by_capacity = true;
        }
        st.phase = if self.is_prewarm_cancelled() {
            PrewarmPhase::Cancelled
        } else if blocks_warmed == 0 && (capped_by_capacity || hit_capacity_limit) {
            PrewarmPhase::CacheFull
        } else {
            PrewarmPhase::Completed
        };
        blocks_warmed
    }

    pub fn pause_flusher(&self, paused: bool) {
        self.flusher_ctx.paused.store(paused, Ordering::Relaxed);
        if !paused {
            if let Some(f) = self.flusher.lock().as_ref() {
                f.notify();
            }
        }
    }

    pub fn telemetry(&self) -> TelemetrySnapshot {
        let hits = self.telemetry.read_hits.load(Ordering::Relaxed);
        let misses = self.telemetry.read_misses.load(Ordering::Relaxed);
        let total = hits + misses;
        let hit_rate = if total == 0 { 0.0 } else { hits as f64 * 100.0 / total as f64 };
        let pol = self.flusher_ctx.policy.read();
        let sb = self.flusher_ctx.sb_state.lock();
        TelemetrySnapshot {
            service_mode: self.service_mode,
            cache_mode: *self.cache_mode.read(),
            profile: pol.detect_profile(),
            iscsi_endpoint: self.iscsi_endpoint.clone(),
            iscsi_connected_sessions: self.iscsi_sessions.load(Ordering::Relaxed) as u32,
            cache_capacity_bytes: self.read_cache.capacity_slots() as u64 * self.block_size,
            cache_used_bytes: self.read_cache.resident_blocks() as u64 * self.block_size,
            hdd_capacity_bytes: self.hdd.capacity_bytes(),
            read_hits: hits,
            read_misses: misses,
            write_hits: self.telemetry.write_hits.load(Ordering::Relaxed),
            write_misses: self.telemetry.write_misses.load(Ordering::Relaxed),
            dirty_hits: self.telemetry.dirty_hits.load(Ordering::Relaxed),
            sequential_bypasses: self.telemetry.sequential_bypasses.load(Ordering::Relaxed),
            promotions: self.telemetry.promotions.load(Ordering::Relaxed),
            promotions_dropped: self.telemetry.promotions_dropped.load(Ordering::Relaxed),
            evictions: self.read_cache.evictions.load(Ordering::Relaxed),
            bytes_read_from_ssd: self.telemetry.bytes_read_from_ssd.load(Ordering::Relaxed),
            bytes_read_from_hdd: self.telemetry.bytes_read_from_hdd.load(Ordering::Relaxed),
            bytes_written_to_ssd: self.telemetry.bytes_written_to_ssd.load(Ordering::Relaxed),
            bytes_written_to_hdd: self.telemetry.bytes_written_to_hdd.load(Ordering::Relaxed)
                + self.flusher_ctx.bytes_flushed.load(Ordering::Relaxed),
            dirty_bytes: self.journal.dirty_bytes(),
            journal_capacity_bytes: self.journal.capacity(),
            journal_fill_pct: self.journal.fill_pct(),
            flusher_paused_for_fg: self.flusher_ctx.paused_for_fg.load(Ordering::Relaxed),
            flusher_rate_mb_s: self.flusher_ctx.flusher_rate_bps.load(Ordering::Relaxed) as f64
                / (1024.0 * 1024.0),
            hdd_latency_ewma_us: self.flusher_ctx.hdd_latency_ewma_us.load(Ordering::Relaxed),
            ssd_latency_ewma_us: self.telemetry.ssd_latency_ewma_us.load(Ordering::Relaxed),
            hit_rate_pct: hit_rate,
            uptime_secs: self.started_at.elapsed().as_secs(),
            clean_shutdown_state: (sb.flags & FLAG_CLEAN_SHUTDOWN) != 0,
            prewarm: self.prewarm_status(),
        }
    }

    /// Clean shutdown: stops background threads, flushes all dirty data, persists sketch, and sets
    /// `FLAG_CLEAN_SHUTDOWN` in the superblock.
    pub fn shutdown(&self) -> io::Result<()> {
        if self.shut_down.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        self.prewarm.cancel.store(true, Ordering::SeqCst);
        if let Some(t) = self.prewarm.worker.lock().take() {
            let _ = t.join();
        }
        if let Some(f) = self.flusher.lock().take() {
            f.stop();
        }
        *self.promo_tx.lock() = None;
        if let Some(t) = self.promo_thread.lock().take() {
            let _ = t.join();
        }
        self.flush_all_dirty()?;

        // Persist frequency sketch to SSD header.
        let sk_bytes = self.sketch.to_bytes();
        let aligned = sk_bytes.len().div_ceil(4096) * 4096;
        let mut padded = vec![0u8; aligned];
        padded[..sk_bytes.len()].copy_from_slice(&sk_bytes);
        if aligned as u64 <= self.flusher_ctx.sb_state.lock().sketch_size {
            self.ssd.write_at(self.sketch_offset, &padded)?;
            self.ssd.flush()?;
        }

        let mut sb = self.flusher_ctx.sb_state.lock();
        sb.flags |= FLAG_CLEAN_SHUTDOWN;
        self.flusher_ctx.sb_mgr.write(&mut sb)?;
        Ok(())
    }
}

impl Drop for CacheEngine {
    fn drop(&mut self) {
        if !self.shut_down.load(Ordering::SeqCst) {
            self.prewarm.cancel.store(true, Ordering::SeqCst);
            if let Some(t) = self.prewarm.worker.lock().take() {
                let _ = t.join();
            }
            if let Some(f) = self.flusher.lock().take() {
                f.stop();
            }
            *self.promo_tx.lock() = None;
            if let Some(t) = self.promo_thread.lock().take() {
                let _ = t.join();
            }
        }
    }
}
