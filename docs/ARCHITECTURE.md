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
- **Privilege split:** read-only IPC requests (`Ping`, `GetTelemetry`, `GetPolicy`, `ListRules`, `ListDisks`, `GetStatus`) work without UAC elevation. Mutating requests check `ImpersonateNamedPipeClient` + `TokenElevation` in `Production` mode (bypassed in `Sandbox` mode).

---

## 3. Storage Traits, I/O Core & Disk Ownership

### Core Storage Abstractions (`crates/engine/src/traits.rs`)
- `CacheStore: Send + Sync`: `capacity_bytes`, `read_at`, `write_at`, `flush`
- `BlockDevice: Send + Sync`: `capacity_bytes`, `sector_size`, `read_at`, `write_at`, `flush`, `is_virtual`

### Windows I/O Core (`iocp.rs`, `aligned.rs`, `windows_disk.rs`)
- **IOCP (`IocpFile` / `AlignedIo`):** Opens handles with `FILE_FLAG_OVERLAPPED | FILE_FLAG_NO_BUFFERING` to avoid double-caching in the Windows system file cache, servicing completions via `CreateIoCompletionPort` / `GetQueuedCompletionStatus` and bounce buffers for sub-sector/unaligned transfers.
- **4 KiB-aligned buffer pool (`AlignedBufferPool`):** Pre-allocated buffers avoid hot-path heap allocations.
- **Physical Disk Safety Guard (`allow_physical_access()`):** Raw `\\.\PhysicalDriveN` access defaults to **disabled** (`PermissionDenied`) in every process unless explicitly unlocked by production entry points (`openwincache-svc --service` / `--console-prod` or `openwincache-cli recover --confirm-physical-disk`).
- **Protected Disk Refusal (`is_protected_system_disk`):** Checks Windows system directory (`GetSystemWindowsDirectoryW`), volume disk extents (`IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`), `pagefile.sys` presence, and GPT EFI System / MBR boot partitions (`IOCTL_DISK_GET_DRIVE_LAYOUT_EX`).
- **SSD Backends:**
  1. `CacheFileStore` (default): `cache.owc` opened with `FILE_SHARE_NONE` (exclusive lock), 16 GiB free-space guardrail (`GetDiskFreeSpaceExW`), pre-allocated via `SetFilePointerEx` + `SetEndOfFile` + best-effort `SetFileValidData`.
  2. `DedicatedPartitionStore`: Raw partition stamped with custom GPT Partition Type GUID `6f8c1b2e-4d3a-4c55-9a7e-0c4f0e5a1b77` (`OPENCACHE_GPT_TYPE_GUID`).

---

## 4. On-Disk Layout & Caching Modes

```text
[ SSD CacheStore ]
├── Superblock A (4 KiB @ 0)      (magic, generation, flushed_seq, journal_head, flags, CRC32C)
├── Superblock B (4 KiB @ 4096)   (alternating copy)
├── Frequency Sketch              (persisted on clean shutdown, CRC32C)
├── Write-Back Journal (~12%)     (4 KiB-aligned ring: 64 B header + payload + WRAP sentinels)
└── Read Cache Pool    (~88%)     (16 / 32 / 64 KiB slots; default 64 KiB)
```

### 4.1 Write-Through Mode (Default)
- Writes go straight to the HDD (`hdd.write_at`, plus `hdd.flush` on FUA).
- Per-block striped version counters (`VERSION_STRIPES = 4096`) are bumped and read-cache entries invalidated **before** acknowledging the write.
- On startup, the read index always starts cold; alternating A/B superblocks record `FLAG_CLEAN_SHUTDOWN` so unclean shutdowns also drop persisted sketch state if needed and never serve stale blocks.
- Read misses return HDD data immediately and enqueue async promotion onto a bounded `sync_channel` (`PROMO_QUEUE_CAP = 256`), dropping promotions under pressure rather than stalling foreground I/O.

### 4.2 Write-Back Mode (Opt-In)
- **4 KiB-aligned append-only ring journal (`journal.rs`):**
  - Each record stores `seq_no`, `hdd_offset`, `byte_len`, `record_bytes`, payload `CRC32C`, and header `CRC32C`.
  - When remaining ring tail space is smaller than a record, an explicit `FLAG_WRAP` sentinel advances cleanly to offset `0`.
  - Reads snapshot intersecting journal overlays **first** (in `seq` order) and merge contiguous/overlapping sub-block writes cleanly, supporting arbitrary 512 B+ unaligned/overlapping I/O.
  - SCSI `FUA` and `SYNCHRONIZE CACHE` call `ssd.flush()` before acknowledging.
- **Continuous Adaptive Trickle-Flusher (`flusher.rs`):**
  - Coalesces overlays in `seq` order into disjoint LBA-sorted runs (`coalesce_batch`) for sequential HDD sweeps.
  - Scales batch size and duty pause across three journal fill tiers (`< 40%`, `40–85%`, `> 85%`), halves batch rate when measured `hdd_latency_ewma_us` exceeds `smr_latency_threshold_us` (SMR drive protection), and yields immediately whenever `fg_reads_in_flight > 0`.
  - **Strict durability order:** (1) write coalesced runs to HDD + `hdd.flush()`, (2) bump block versions + invalidate read cache, (3) persist `flushed_seq` + `journal_head` in the alternating superblock, (4) reclaim ring space (`journal.complete`) and promote `read_after_write` blocks when `write_to_read_promotion` is enabled.
- **Crash Recovery:** Scans forward from `journal_head` verifying contiguous `seq_no`, header CRC32C, and payload CRC32C, rebuilding the dirty overlay index cleanly.

---

## 5. Eviction, Frequency Sketch, Profiles & Rules

- **Sharded S3-FIFO (`eviction.rs`):** 64 `RwLock` shards for concurrent read hits with atomic per-entry hit counters (capped at 3), `small` probation queue (default 10%), `main` queue (90%), and `ghost` list for scan resistance.
- **Decaying Frequency Sketch (`sketch.rs`):** 4-row 4-bit Count-Min Sketch with conservative increments and periodic halving based on total bytes read (`decay_interval_gb`).
- **Workload Profiles (`seq_detect.rs`):**
  - `Balanced`: caches sequential streams after repeated hits (`sequential_promotion_hits >= 2`).
  - `GamingAndApps`: bypasses long sequential reads (`>= 256 KiB`) to preserve random asset hot sets and reduce SSD wear.
  - `MediaAndVideo`: caches sequential streams (`hits >= 1`) with 4-block async read-ahead.
  - `Custom`: arbitrary policy knobs.
- **Rules & Pre-warming (`rules.rs`):**
  - Resolves NTFS file-to-volume extents via `FSCTL_GET_RETRIEVAL_POINTERS` and tracks volume updates via `FSCTL_QUERY_USN_JOURNAL` (or virtual extents in sandbox mode).
  - Precedence: `Exclude > Pin > Profile`.
  - `prewarm_folder` loads pinned folder extents in the background while yielding to foreground reads.

---

## 6. Loopback iSCSI & Windows Lifecycle

- **RFC 3720 Target (`crates/engine/src/iscsi/`):** Supports Discovery (`SendTargets=All`) and Normal sessions, Immediate Data + R2T/Data-Out writes, multi-PDU Data-In reads, NOP-Out/In keepalives, and Logout.
- **SCSI SBC-3/SPC-4 (`scsi.rs`):** `TEST UNIT READY`, `REQUEST SENSE`, `INQUIRY` (standard + VPD `0x00`, `0x80`, `0x83`, `0xB0`), `REPORT LUNS`, `MODE SENSE (6)/(10)` (Caching Page `0x08`), `START STOP UNIT`, `READ CAPACITY (10)/(16)`, `READ/WRITE (6)/(10)/(16)` with `FUA`, `VERIFY (10)`, and `SYNCHRONIZE CACHE (10)/(16)`.
- **SCM & Power (`scm.rs`, `msiscsi.rs`):** Handles `SERVICE_CONTROL_PRESHUTDOWN`, `SERVICE_CONTROL_STOP`, and `SERVICE_CONTROL_POWEREVENT` (`PBT_APMSUSPEND` pauses flusher & drains dirty journal; `PBT_APMRESUMEAUTOMATIC` resumes). Dynamically loads `iscsidsc.dll` (`AddIScsiStaticTargetW`, `LoginIScsiTargetW`, `LogoutIScsiTarget`, `RemoveIScsiStaticTargetW`). Before logging out of the loopback session on stop, the service `FlushFileBuffers` each cached volume so NTFS data/metadata still in the Windows cache reaches the engine even on a forced teardown.
- **Installer (`installer/openwincache.iss`):** upgrade/uninstall close the tray + UI, pin the service stopped (no SCM recovery restarts, demand start) and stop it with a single `openwincache-cli service stop --timeout 300` behind a marquee page (Inno pumps messages during `Exec`, so the wizard never freezes); post-install restores `start= auto`, crash-restart recovery actions, and the service DACL, then starts the tray as the signed-in user.

---

## 7. Phased Roadmap & Key Risks

| Phase | Scope | Status / Exit Criteria |
|---|---|---|
| **Phase 0: Validation spike** | Loopback iSCSI target + `MSiSCSI` login, `PRESHUTDOWN`, sleep/resume, HVCI/Secure Boot | Engine + loopback target implemented; real `msiscsi.sys` + VM validation pending |
| **v1.0: Safe read cache** | Write-through cache, S3-FIFO + sketch, profiles, Named Pipe, CLI, Slint UI | Core implemented & sandbox-verified; installer & disk wizard pending |
| **v1.1 / v2.0: Write-back & NTFS rules** | Journaled write-back, adaptive flusher, extent rules, pre-warming | Implemented & verified in 220-iter crash-fuzz harness; live NTFS VM tests pending |

### Mitigations Summary
- **Dual-mount prevention:** Take physical HDD offline (`IOCTL_DISK_SET_DISK_ATTRIBUTES`), refuse OS/boot/pagefile disks, re-verify on startup.
- **Shutdown / sleep hangs:** `SERVICE_CONTROL_PRESHUTDOWN`, overlapped Named Pipe `WaitForMultipleObjects` shutdown event, ordered teardown (`PipeServer` -> `MSiSCSI` logout -> `IscsiTargetServer` -> `CacheEngine::shutdown` -> online restore).
- **SMR HDD latency spikes:** EWMA write latency tracking + bandwidth cap + foreground read yielding.
- **Cleanliness in dev/test:** Sandbox mode (`VirtualDisk`, `VirtualCacheStore`, built-in `IscsiInitiatorClient`) exercises the full engine, iSCSI, IPC, and UI stack without touching physical disks or SCM.
