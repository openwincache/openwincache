# AGENTS.md — Contributor & AI Agent Guide

Read this before modifying or running code in `openwincache`.

## 1. Non-Negotiable Safety Rules

1. **NEVER touch physical disks during dev or tests.** Do not open, partition, format, or offline any `\\.\PhysicalDriveN`, and do not call `openwincache_engine::backend::windows_disk::allow_physical_access()` in tests, examples, or sandbox paths.
2. **NEVER install Windows Services (`sc.exe`), modify `MSiSCSI`, or alter system registry/PATH** during automated testing or local dev runs. All dev environment activation is session-local via `. .\scripts\dev-env.ps1`.
   - **Only exception to rules 1 and 2:** `scripts/ci-live-windows-test.ps1`, which runs on GitHub-hosted runners (VMs deleted after each job) against a VHDX it creates itself. Never run it elsewhere, and never weaken or bypass its guard.
3. **Leave zero lingering state.** Any spawned `openwincache-svc` sandbox process must be shut down cleanly (`IpcRequest::Shutdown` or Ctrl+C), and tests must use `VirtualDisk` / `VirtualCacheStore` or delete-on-close `tempfile` handles.

---

## 2. Repository Map

- `crates/protocol` (`openwincache-protocol`): IPC types (`lib.rs`) and overlapped Named Pipe transport (`pipe.rs`).
- `crates/engine` (`openwincache-engine`):
  - `backend/virtual_dev.rs`: `VirtualDisk`, `VirtualCacheStore`, `FaultController`.
  - `backend/iocp.rs` & `backend/windows_disk.rs`: Windows IOCP + guarded production disk/file/partition backends.
  - `engine.rs`, `flusher.rs`, `journal.rs`, `eviction.rs`, `sketch.rs`, `superblock.rs`, `regions.rs`, `seq_detect.rs`, `rules.rs`, `aligned.rs`.
  - `iscsi/`: RFC 3720 target (`target.rs`, `scsi.rs`, `pdu.rs`) and test initiator (`initiator.rs`).
- `crates/service` (`openwincache-svc`): Headless service binary (**must keep zero GUI dependencies**).
- `crates/cli` (`openwincache-cli`): IPC CLI, `sandbox`, `iscsi-test`, `bench`, `perf-bench`, `crash-fuzz`, `service start|stop|status|configure`, and gated `recover`.
- `crates/ui` (`openwincache-ui`): Optional Slint Fluent 2 desktop UI (`ui/app.slint`, `src/main.rs`, `src/updater/`). Production mode is single-instance, auto-starts the service, and includes the in-app GitHub Releases updater & "What's new" dialog; `--sandbox` is dev-only.
- `crates/tray` (`openwincache-tray`): Raw Win32 notification-area icon (status, open UI, Start with Windows, Exit = stop service). No GUI framework.
- `crates/protocol/src/elevated.rs` / `pipe/result.rs`: One-shot UAC helper contract (allowlist, command line) and its outbound-only result pipe.
- `crates/protocol/src/svcctl.rs` / `instance.rs`: SCM start/stop/query client and UI↔tray named mutex/events.
- `.github/release-notes/`: User-facing release notes (`v<version>.md`) written in simple, non-technical English (used by both GitHub Releases and the app's offline "What's new" popup).
- `scripts/ci-live-windows-test.ps1`: End-to-end test of the installed app on a GitHub-hosted runner (CI job `live-windows-test`).
- `docs/ARCHITECTURE.md`: Full technical architecture and design specs.
- `docs/TESTING.md`: Sandbox, benchmark, and crash-fuzz instructions.

---

## 3. Setup, Build & Test Commands

One-step environment setup (auto-detects MSVC, or installs portable `llvm-mingw` inside `.toolchain/` without touching system settings):

```powershell
.\scripts\setup-dev.ps1
```

In any new PowerShell session before running `cargo` (when using the portable GNU toolchain):

```powershell
. .\scripts\dev-env.ps1
cargo build --workspace
cargo test-all
```

Cargo `xtask` aliases (defined in `.cargo/config.toml`):
- `cargo dev` — Builds debug service + UI, launches the virtual sandbox + UI (`--no-tray`), and shuts down cleanly on UI close.
- `cargo app -- --physical-disk <N> --cache-file <path>` — Builds release binaries and runs the real Windows Service + UI end-user workflow (Admin VM/prod shell only; installs a temporary `OpenWinCache` Windows Service and stops/deletes it + restores the disk Online on exit).
- `cargo test-all` — Runs `cargo test --workspace` plus live sandbox CLI `status`, `iscsi-test`, `bench`, and 200-iter `crash-fuzz`.
- `cargo dist` — Builds release `.exe` binaries into `target\release\`.
- `cargo installer` — Builds release `.exe` binaries and packages `target\installer\OpenWinCache-<version>-x64-Setup.exe` via Inno Setup 6 (`installer\openwincache.iss`).

---

## 4. Critical Engineering Invariants

When editing the engine or IPC layers, preserve these invariants:
- **3-tier read order (`engine.rs`):** Always snapshot `WriteBackJournal` overlays **before** reading base blocks from `S3FifoCache` or `BlockDevice`, and check contiguous coverage across multiple overlays.
- **Write-through invalidation (`engine.rs`):** Bump `block_versions` and invalidate `S3FifoCache` **before** acknowledging writes (and re-invalidate after HDD write to fence concurrent promotions).
- **Write-back durability order (`flusher.rs`, `journal.rs`):** (1) Snapshot batch metadata under `journal.state.read()`, release lock, read aligned journal chunks from SSD, coalesce in `seq` order into 4 KiB-aligned LBA-sorted runs -> write to HDD via pipelined `write_batch` -> `hdd.flush()`, (2) bump versions & invalidate read cache, (3) persist `flushed_seq` + `journal_head` in alternating A/B `SuperblockManager`, (4) reclaim ring space via `journal.complete`, wake `space_wait` waiters, and enqueue `read_after_write` promotions.
- **Persistent read-cache safety (`engine.rs`, `regions.rs`, `superblock.rs`):** Every HDD write must hold a `RegionTracker::begin_hdd_write` guard, taken **before** the write and kept until the read cache is invalidated. A checkpoint calls `start_epoch`, flushes the HDD, writes the index to the inactive A/B half with `ssd.flush()`, and only then calls `commit_index` (index pointer and region map in one superblock write). Restored blocks must pass `verify_restored` before their data is used. Validate `hdd_state_hash` + `external_state_token` before reloading on startup.
- **Clean shutdown (`engine.rs`, `runtime.rs`):** Cancel/join `usn_thread` (`refresh_with_cancel`), flush volumes & detach MSiSCSI (dropping `IscsiTargetServer` sockets immediately without burning idle timeouts), stop checkpoint/prewarm/`TrickleFlusher`/`promo_thread`, drain dirty writes (`flush_all_dirty` skips idle `hdd.flush()`), persist `FrequencySketch` and (only if `index_dirty`) the read-cache index behind a single `ssd.flush()`, reuse cached `hdd_state_hash` when `sample_epoch` is unchanged, then write `FLAG_CLEAN_SHUTDOWN` superblock. `shutdown_within(budget)` may leave data in the journal, so use a budget only when the HDD stays offline until the next start.
- **Restart after a service crash (`runtime.rs`, `msiscsi.rs`, `windows_disk.rs`):** Windows keeps the iSCSI disk mounted and holds its I/O until the target is back, so nothing on the start path may touch a file system on that disk before `IscsiTargetServer` runs (`MountScan` skips it). Windows may only continue its session on the cache that acknowledged its writes (`can_continue_session`); otherwise log it out first.
- **Named Pipe shutdown (`pipe.rs`):** All overlapped server reads/writes/accepts wait on `[io_event, shutdown_event]` so `PipeServer::shutdown()` never hangs.
- **Privilege split:** Keep `openwincache-svc` completely free of GUI crates; keep `allow_physical_access()` off by default. The UI never elevates itself: admin-only changes go through the one-shot `openwincache-cli apply-elevated` helper (`protocol/src/elevated.rs`), which takes its full request list from the command line, accepts only allowlisted requests and exits. Never give it another input channel or keep it running.
- **Desktop processes never fight the installer:** the tray only starts the service on an explicit user click, and must signal the UI to exit *before* stopping the service (an open UI auto-starts a stopped service). Dev tooling launches the UI with `--no-tray`; never write the HKCU Run value from tests.
