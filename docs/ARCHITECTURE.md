# OpenWinCache — Architecture & Technical Design

## 1. Overview & Design Principles

OpenWinCache is a user-mode Windows 10/11 **block-level SSD cache** for secondary HDDs with **zero custom kernel drivers** (HVCI / Secure Boot safe, no EV/WHQL signing required).

### Scope Boundaries
- Caches **non-`C:` secondary drives only**. A user-mode service cannot cache the OS boot volume because `C:` must mount before services start.
- The underlying physical HDD stays **standard, untouched NTFS**. Taking it back **Online** restores direct Windows access immediately.
- The SSD cache (`cache.owc` or dedicated partition) can live on any SSD, including `C:`.

---

## 2. Tech Stack & Workspace Crates

| Layer | Choice | Rationale |
|---|---|---|
| Language | **Rust** (Cargo workspace, `windows` v0.58) | Predictable latency, compile-time concurrency safety |
| Block transport | **Loopback iSCSI** (`127.0.0.1:3260`) via inbox `msiscsi.sys` | No custom kernel driver; HVCI & Secure Boot compatible |
| Desktop UI | **Slint** (Fluent 2 theme, `femtovg` + software fallback) | Native Win11 look, auto dark/light, zero GPU impact when closed |
| IPC | Overlapped Windows **Named Pipe** (`u32` LE + JSON) | Local, low overhead, token-impersonation privilege split |

```text
openwincache/
├── crates/
│   ├── protocol/   # Shared IPC schema + multi-client overlapped Named Pipe server/client
│   ├── engine/     # CacheEngine, S3-FIFO, FrequencySketch, WriteBackJournal, TrickleFlusher,
│   │               # RuleEngine, VirtualDisk/VirtualCacheStore, IOCP/Windows backends, iSCSI stack
│   ├── service/    # openwincache-svc.exe  (headless service, SCM + MSiSCSI + Sandbox; zero GUI deps)
│   ├── cli/        # openwincache-cli.exe  (IPC control, iSCSI test, benchmarks, crash-fuzz, recovery)
│   ├── ui/         # openwincache-ui.exe   (Slint Fluent 2 dashboard; optional at runtime)
│   └── tray/       # openwincache-tray.exe (raw Win32 notification-area icon; ~1-3 MB RAM)
├── docs/           # Technical architecture and testing guides
└── scripts/        # Dev setup, sandbox runner, and manual production SCM scripts
```

### Data Path

```text
App / Game reads D:
   -> NTFS -> msiscsi.sys (Microsoft iSCSI Initiator)
      -> TCP loopback 127.0.0.1:3260
         -> openwincache-svc (RFC 3720 iSCSI target + CacheEngine)
              -> Tier 1: Write-Back Journal dirty overlays (if Write-Back active)
              -> Tier 2: SSD Read Cache Pool (S3-FIFO slot lookup)
              -> Tier 3: Backing HDD (PhysicalDriveN offline, or VirtualDisk in sandbox)
                         + asynchronous non-blocking promotion to SSD
```

### Process & Privilege Split
- **Service and UI are separate processes.** Closing `openwincache-ui.exe` exits the GPU window completely.
- **Tray icon (`openwincache-tray.exe`):** a tiny per-user process (one hidden window + one thread polling the SCM state and two read-only IPC requests every 3 s) that shows whether caching is active. Click opens/raises the UI; the menu toggles *Start with Windows* (`HKCU\...\Run`, honoring Task Manager's StartupApproved flag) and *Exit OpenWinCache*, which signals the UI to close and then stops the service through the SCM (a normal stop: pending writes are flushed first).
- **Service lifecycle from the desktop:** the UI (single instance, `Local\OpenWinCache.UI`) starts the `OpenWinCache` service automatically when it is stopped (after *Exit*, or after it was ended in Task Manager and SCM recovery did not restart it), showing a "Starting OpenWinCache…" screen instead of asking the user. The installer grants Interactive Users start/stop/query rights on the service DACL so neither the tray nor the UI needs UAC for this; older installs fall back to a UAC-elevated `openwincache-cli service start|stop`. `--sandbox` is developer-only and never shown to end users.
- **UI ↔ tray coordination (`protocol::instance`):** named mutexes/events created with an Authenticated-Users DACL and a low integrity label, so the unelevated tray can raise or close an elevated UI.
- **Privilege split:** the UI runs as the signed-in user and never elevates itself. Read-only IPC requests, `FlushDirty` and `CancelPrewarm` work for every local user; all other requests need an elevated client (`IpcRequest::requires_admin`, checked by the service with `ImpersonateNamedPipeClient` + `TokenElevation` in `Production` mode, bypassed in `Sandbox` mode).
- **Applying changes (`ui::pending`, `ui::elevation`, `protocol::elevated`):** settings changes are collected in the UI and sent together by *Apply*. When the service answers the first request with `access_denied`, the UI starts the installed `openwincache-cli.exe apply-elevated <nonce> <requests>` through UAC, once for the whole list. Declining the prompt changes nothing and keeps the changes pending. Security rules for this helper:
  - The executable is only taken from the service's install directory (`svcctl::trusted_install_exe`).
  - The complete request list is on the command line, so what the user approves cannot change afterwards. Never pass it through a file, pipe or environment variable.
  - The helper accepts only an explicit allowlist (`elevated::is_allowed`), only talks to the production pipe after verifying its owner, and exits when done. Do not turn it into a long-running broker.
  - Results return over a one-shot, outbound-only pipe with a random name; the UI accepts it only if SYSTEM or Administrators own it.

---

## 3. Storage Traits, I/O Core & Disk Ownership

### Core Storage Abstractions (`crates/engine/src/traits.rs`)
- `CacheStore: Send + Sync`: `capacity_bytes`, `read_at`, `write_at`, `write_batch`, `flush`
- `BlockDevice: Send + Sync`: `capacity_bytes`, `sector_size`, `read_at`, `write_at`, `write_batch`, `flush`, `is_virtual`, `disk_fingerprint`

### Windows I/O Core (`iocp.rs`, `aligned.rs`, `windows_disk.rs`)
- **IOCP (`IocpFile` / `AlignedIo`):** Opens handles with `FILE_FLAG_OVERLAPPED | FILE_FLAG_NO_BUFFERING` to avoid double-caching in the Windows system file cache, servicing completions across 4 worker threads via `CreateIoCompletionPort` / `GetQueuedCompletionStatus`. Supports pipelined multi-I/O batch writes (`write_at_raw_batch`, up to 8 concurrent overlapped writes in flight for SATA/SAS NCQ saturation) and zero-copy fast paths for 4 KiB-aligned buffers, falling back to bounce buffers only for sub-sector/unaligned transfers.
- **4 KiB-aligned buffer pool & TLS scratch (`AlignedBufferPool`, `with_tls_aligned_buf`):** Pre-allocated aligned buffers and thread-local scratch buffers eliminate hot-path heap allocations.
- **Physical Disk Safety Guard (`allow_physical_access()`):** Raw `\\.\PhysicalDriveN` access defaults to **disabled** (`PermissionDenied`) in every process unless explicitly unlocked by production entry points (`openwincache-svc --service` / `--console-prod` or `openwincache-cli recover --confirm-physical-disk`).
- **Protected Disk Refusal (`is_protected_system_disk`):** Checks Windows system directory (`GetSystemWindowsDirectoryW`), volume disk extents (`IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`), `pagefile.sys` presence, and GPT EFI System / MBR boot partitions (`IOCTL_DISK_GET_DRIVE_LAYOUT_EX`).
- **SSD Backends:**
  1. `CacheFileStore` (default): `cache.owc` opened with `FILE_SHARE_NONE` (exclusive lock), 5 GiB free-space guardrail when creating or growing (`GetDiskFreeSpaceExW`; skipped when opening an already-allocated file), pre-allocated via `SetFilePointerEx` + `SetEndOfFile` + best-effort `SetFileValidData`.
  2. `DedicatedPartitionStore`: Raw partition stamped with custom GPT Partition Type GUID `6f8c1b2e-4d3a-4c55-9a7e-0c4f0e5a1b77` (`OPENCACHE_GPT_TYPE_GUID`).

---

## 4. On-Disk Layout & Caching Modes

```text
[ SSD CacheStore (v2 layout) ]
├── Superblock A (4 KiB @ 0)      (magic, generation, flushed_seq, journal_head, index ptr, changed-region map, CRC32C)
├── Superblock B (4 KiB @ 4096)   (alternating copy)
├── Frequency Sketch              (saved with every index checkpoint, CRC32C)
├── Read-Cache Index A/B          (alternating crash-safe S3-FIFO index snapshots, CRC32C)
├── Write-Back Journal (~12%)     (4 KiB-aligned ring: 64 B header + up to 1 MiB payload + WRAP)
└── Read Cache Pool    (~88%)     (16 / 32 / 64 KiB slots; default 64 KiB)
```

### 4.1 Write-Through Mode (Default)
- Writes go straight to the HDD (`hdd.write_at`, plus `hdd.flush` on FUA).
- Per-block striped version counters (`VERSION_STRIPES = 4096`) are bumped and read-cache entries invalidated **before** acknowledging the write (and re-invalidated after to fence concurrent promotions).
- **Persistent warm read cache:** The S3-FIFO index and frequency sketch are saved on clean shutdown (skipped if nothing changed) and by a background checkpoint: within about 5 minutes while the SSD holds no index yet, then every 30 minutes if worthwhile. Checkpoints run alongside reads and writes. On startup the index reloads once the `hdd_state_hash` and `external_state_token` (NTFS USN journal or offline-reboot token) checks pass.
- **Power-loss recovery by region (`regions.rs`):** The HDD is divided into up to 30,400 equal regions (1 TB: 32 MiB, 4 TB: 126 MiB). Before the first HDD write to a region after a checkpoint, its bit is made durable in the superblock. After an unclean stop only cached blocks in marked regions are dropped; the rest of the cache stays warm. A checkpoint flushes the HDD write cache first, then publishes the new index and a fresh map in one superblock write. Write-Back marks regions when the flusher writes to the HDD, not when a write enters the journal, because journal overlays always sit on top of cached blocks.
- **Checksum on first use:** Slots can be reused after a checkpoint without any HDD write, so the first read of every restored block reads the whole block and compares its CRC32C. A mismatch is a normal cache miss. Later reads of that block have no extra cost.
- **What a crash still costs:** blocks cached since the last checkpoint, blocks in regions written since then, and the whole cache if the HDD areas sampled by `hdd_state_hash` changed (for example a partition-table edit). All of this applies equally to cache files and dedicated partitions.
- **Fast read path:** Single-block hits use 4 KiB sub-block SSD reads; multi-block hits coalesce up to 16 contiguous slots (`1 MiB`) into one SSD read; multi-block cold misses coalesce up to 16 contiguous blocks into one sequential HDD read and pass full-block prefetched buffers to `owc-promoter` (`PROMO_QUEUE_CAP = 256`) so promotions write straight to SSD without reading the HDD a second time.

### 4.2 Write-Back Mode (Opt-In)
- **4 KiB-aligned append-only ring journal (`journal.rs`):**
  - Each record carries up to **1 MiB** of payload (using thread-local aligned scratch buffers) with `seq_no`, `hdd_offset`, `byte_len`, `record_bytes`, payload `CRC32C`, and header `CRC32C`.
  - When remaining ring tail space is smaller than a record, an explicit `FLAG_WRAP` sentinel advances cleanly to offset `0`.
  - Reads snapshot intersecting journal overlays **first** (in `seq` order) and merge contiguous/overlapping sub-block writes cleanly, supporting arbitrary 512 B+ unaligned/overlapping I/O.
  - SCSI `FUA` and `SYNCHRONIZE CACHE` call `ssd.flush()` before acknowledging; SCSI `UNMAP` discards pending dirty overlays for deleted or cancelled files before they reach the HDD.
  - `peek_batch()` releases the journal `RwLock` before performing SSD reads and coalesces contiguous ring segments into up to 4 MiB aligned sequential SSD reads, preventing foreground write stalls.
- **High-Throughput Adaptive Flusher (`flusher.rs`):**
  - Coalesces overlays in `seq` order in O(N) time into disjoint LBA-sorted 4 KiB-aligned runs up to **4 MiB** (`coalesce_batch_aligned`) and submits them via NCQ-pipelined `hdd.write_batch()`.
  - When the HDD has no active foreground reads, drains continuously in **4–16 MiB** sweeps (capped at half the journal ring for double-buffering) with zero artificial sleep and one `hdd.flush()` + superblock commit per sweep; `flush_all()` uses **32 MiB** sweeps.
  - **Defer-write hold window (`defer_write_secs`, 0–300 s):** Optionally holds dirty overlays in the crash-safe SSD journal until the oldest live write reaches `defer_write_secs`, allowing repeated overwrites to coalesce into a single final HDD write and short-lived temporary files to be discarded via `UNMAP` before touching the HDD. Bypassed immediately under journal fill pressure (`>= 50%` fill, `>= 50%` `max_dirty_bytes`, or `urgent`), for crash-recovered overlays, and on explicit flush / mode switch / sleep / clean shutdown.
  - Yields immediately to foreground reads (`fg_reads_in_flight > 0` / `fg_idle_gap`), scales down when `hdd_latency_ewma_us` exceeds `smr_latency_threshold_us` (SMR drive protection), and coordinates backpressure smoothly via `urgent` + `space_wait` condvar instead of stalling foreground writers to 0 MB/s.
  - **Strict durability order:** (1) write coalesced aligned runs via `hdd.write_batch()` + `hdd.flush()`, (2) bump block versions + invalidate read cache, (3) persist `flushed_seq` + `journal_head` in the alternating superblock, (4) reclaim ring space (`journal.complete`), wake waiting writers, and promote `read_after_write` blocks when `write_to_read_promotion` is enabled.
- **Crash Recovery:** Scans forward from `journal_head` verifying contiguous `seq_no`, header CRC32C, and payload CRC32C, rebuilding the dirty overlay index cleanly.
- **Reconnect after a service crash:** Windows keeps the iSCSI disk mounted and holds its I/O for about a minute while it retries the connection. The restarted service recovers the journal, starts the target and waits up to 20 s for Windows to log in again, so open programs only see a pause. This is only done when the HDD stayed offline and the engine recovered the same cache; otherwise, or if Windows does not come back, the old session is logged out and a new one is created.

---

## 5. Eviction, Frequency Sketch, Profiles & Rules

- **Sharded S3-FIFO (`eviction.rs`):** 64 `RwLock` shards for concurrent read hits with atomic per-entry hit counters (capped at 3), `small` probation queue (default 10%), `main` queue (90%), and `ghost` list for scan resistance.
- **Decaying Frequency Sketch (`sketch.rs`):** 4-row 4-bit Count-Min Sketch with conservative increments and periodic halving based on total bytes read (`decay_interval_gb`).
- **Workload Profiles (`seq_detect.rs`, `protocol`):**
  - `Balanced`: caches sequential streams after repeated hits (`sequential_promotion_hits >= 2`), 10 s defer-write delay.
  - `GamingAndApps`: bypasses long sequential reads (`>= 256 KiB`) to preserve random asset hot sets and reduce SSD wear, 30 s defer-write delay.
  - `MediaAndVideo`: caches sequential streams (`hits >= 1`) with 4-block async read-ahead, 0 s (immediate) defer-write delay.
  - `Custom`: arbitrary policy knobs.
- **Rules & Pre-warming (`rules.rs`):**
  - Resolves NTFS file-to-volume extents via `FSCTL_GET_RETRIEVAL_POINTERS` and tracks volume updates via `FSCTL_QUERY_USN_JOURNAL` (or virtual extents in sandbox mode).
  - Precedence: `Exclude > Pin > Profile`.
  - `prewarm_folder` loads pinned folder extents in the background while yielding to foreground reads.

---

## 6. Loopback iSCSI & Windows Lifecycle

- **RFC 3720 Target (`crates/engine/src/iscsi/`):** Supports Discovery (`SendTargets=All`) and Normal sessions, 2 MiB loopback socket buffers, Immediate Data (up to 256 KiB `FirstBurstLength`) + R2T/Data-Out writes (up to 1 MiB `MaxBurstLength`), multi-PDU Data-In reads, NOP-Out/In keepalives, active socket shutdown on stop, and Logout.
- **SCSI SBC-3/SPC-4 (`scsi.rs`):** `TEST UNIT READY`, `REQUEST SENSE`, `INQUIRY` (standard + VPD `0x00`, `0x80`, `0x83`, `0xB0`, `0xB2`), `REPORT LUNS`, `MODE SENSE (6)/(10)` (Caching Page `0x08`), `START STOP UNIT`, `READ CAPACITY (10)/(16)`, `READ/WRITE (6)/(10)/(16)` with `FUA`, `UNMAP` (TRIM), `VERIFY (10)`, and `SYNCHRONIZE CACHE (10)/(16)`.
- **SCM, Power & Fast Teardown (`scm.rs`, `msiscsi.rs`, `runtime.rs`):** Handles `SERVICE_CONTROL_PRESHUTDOWN`, `SERVICE_CONTROL_STOP`, and `SERVICE_CONTROL_POWEREVENT` (`PBT_APMSUSPEND` pauses flusher & drains dirty journal; `PBT_APMRESUMEAUTOMATIC` resumes). Dynamically loads `iscsidsc.dll` (`AddIScsiStaticTargetW`, `LoginIScsiTargetW`, `LogoutIScsiTarget`, `RemoveIScsiStaticTargetW`). On stop, cancels any in-flight USN rule walk immediately, flushes cached NTFS volumes, logs out MSiSCSI (dropping the target socket immediately on forced busy teardown instead of waiting out idle polls), and finishes `CacheEngine::shutdown()` with zero unnecessary HDD flushes, seeks, or index rewrites when already clean. During a Windows shutdown with the HDD kept offline, pending write-back data is written for at most 8 s; the rest stays in the SSD journal and is replayed on the next start. The installer raises the preshutdown limit from 10 s to 30 s (`openwincache-cli service configure`); this is an upper bound, Windows continues as soon as the service stops.
- **In-App Updater & Installer (`crates/ui/src/updater/`, `installer/openwincache.iss`):** The UI checks GitHub Releases over WinHTTP (with ETag caching, Stable/Pre-release channel selection, SHA-256 verification against `SHA256SUMS.txt`, and an offline/online "What's new" popup). Upgrade/uninstall close the tray + UI, pin the service stopped, and stop it with `openwincache-cli service stop --timeout 300` behind a word-wrapped marquee progress page; post-install restores `start= auto`, crash-restart recovery actions, and the service DACL, then starts the tray as the signed-in user.

---

## 7. Release Status & Key Mitigations

| Milestone | Scope | Status |
|---|---|---|
| **v0.1 Alpha** | Core cache engine, loopback iSCSI target, S3-FIFO + sketch, Write-Back journal, rules, pre-warming, setup wizard, installer | Released |
| **v0.2 Alpha / Beta** | System tray icon, auto-starting service, persistent A/B read-cache index across restarts, fast read path, in-app GitHub updater & "What's new" dialog | Released |
| **v0.4 Beta** | NCQ-pipelined batch HDD writes, 1 MiB journal records, lock-free coalesced journal reads, stall-free 4–32 MiB elevator sweeps, coalesced multi-block cold reads, fast clean shutdown/updates, calmed UI speed-up range | Released |
| **v0.5** | Configurable write-back defer-write delay across profiles/CLI/UI, warm read-cache preservation across in-place updates and restarts, reduced idle SSD/HDD wear, and two-step update download/install flow | Released |
| **v0.6 Beta** | Resilient boot start: saved setup kept and retried in the background when drives are not ready yet, target HDD returned Online only when no write-back data can be stranded, offline target HDD never misclassified as a system disk, SCM status stays RUNNING after setup so STOP/PRESHUTDOWN are always delivered | Released |
| **v0.7** | Skip free-space guardrail when opening/shrinking an already-allocated cache file, 5 GiB safety reserve for new/growing caches, fast 3-retry (~10 s) boot readiness with instant fail-fast on non-transient errors, wizard error banner shown across all steps with auto-jump to Review, and filtered virtual iSCSI/network/optical volumes | Released |
| **v0.7.1** | Brazilian Portuguese (pt-BR) localization for the UI, tray and installer (bundled Slint gettext catalogs + JSON catalogs for Rust-side copy), live display-language picker in Settings and the setup wizard persisted to `prefs.json`, and the Updates page renamed to Settings | Released |
| **v0.7.2 Beta** | Fix SCSI `Allocation Length` truncation in `READ CAPACITY (16)` and `REQUEST SENSE` so >2 TB hard drives enumerate cleanly over loopback iSCSI without spurious residual overflow errors | Released |
| **v0.8.0 Beta** | High-throughput loopback iSCSI reads (1 MiB optimal transfer length in VPD `0xB0`, concurrent per-connection read workers with batched response draining, adaptive multi-connection sessions MC/S with single-connection fallback) strictly isolated, pinned Stable vs Pre-release update channels, read cache kept after power loss (changed-region tracking, CRC32C check of restored blocks), and Windows reconnecting to its mounted disk after a service crash | Current |

### Mitigations Summary
- **Dual-mount prevention:** Take physical HDD offline (`IOCTL_DISK_SET_DISK_ATTRIBUTES`), refuse OS/boot/pagefile disks, re-verify on startup.
- **Shutdown / sleep hangs:** `SERVICE_CONTROL_PRESHUTDOWN`, overlapped Named Pipe `WaitForMultipleObjects` shutdown event, ordered teardown (`PipeServer` -> `MSiSCSI` logout -> `IscsiTargetServer` -> `CacheEngine::shutdown` -> online restore).
- **SMR HDD latency spikes:** EWMA write latency tracking + bandwidth cap + foreground read yielding.
- **Cleanliness in dev/test:** Sandbox mode (`VirtualDisk`, `VirtualCacheStore`, built-in `IscsiInitiatorClient`) exercises the full engine, iSCSI, IPC, and UI stack without touching physical disks or SCM.
