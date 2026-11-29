# AGENTS.md — Contributor & AI Agent Guide

Read this before modifying or running code in `openwincache`.

## 1. Non-Negotiable Safety Rules

1. **NEVER touch physical disks during dev or tests.** Do not open, partition, format, or offline any `\\.\PhysicalDriveN`, and do not call `openwincache_engine::backend::windows_disk::allow_physical_access()` in tests, examples, or sandbox paths.
2. **NEVER install Windows Services (`sc.exe`), modify `MSiSCSI`, or alter system registry/PATH** during automated testing or local dev runs. All dev environment activation is session-local via `. .\scripts\dev-env.ps1`.
3. **Leave zero lingering state.** Any spawned `openwincache-svc` sandbox process must be shut down cleanly (`IpcRequest::Shutdown` or Ctrl+C), and tests must use `VirtualDisk` / `VirtualCacheStore` or delete-on-close `tempfile` handles.

---

## 2. Repository Map

- `crates/protocol` (`openwincache-protocol`): IPC types (`lib.rs`) and overlapped Named Pipe transport (`pipe.rs`).
- `crates/engine` (`openwincache-engine`):
  - `backend/virtual_dev.rs`: `VirtualDisk`, `VirtualCacheStore`, `FaultController`.
  - `backend/iocp.rs` & `backend/windows_disk.rs`: Windows IOCP + guarded production disk/file/partition backends.
  - `engine.rs`, `flusher.rs`, `journal.rs`, `eviction.rs`, `sketch.rs`, `superblock.rs`, `seq_detect.rs`, `rules.rs`, `aligned.rs`.
  - `iscsi/`: RFC 3720 target (`target.rs`, `scsi.rs`, `pdu.rs`) and test initiator (`initiator.rs`).
- `crates/service` (`openwincache-svc`): Headless service binary (**must keep zero GUI dependencies**).
- `crates/cli` (`openwincache-cli`): IPC CLI, `sandbox`, `iscsi-test`, `bench`, `crash-fuzz`, and gated `recover`.
- `crates/ui` (`openwincache-ui`): Optional Slint Fluent 2 desktop UI (`ui/app.slint`, `src/main.rs`). Production mode is single-instance and auto-starts the service; `--sandbox` is dev-only.
- `crates/tray` (`openwincache-tray`): Raw Win32 notification-area icon (status, open UI, Start with Windows, Exit = stop service). No GUI framework.
- `crates/protocol/src/svcctl.rs` / `instance.rs`: SCM start/stop/query client and UI↔tray named mutex/events.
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
- **Write-back durability order (`flusher.rs`):** (1) Coalesce overlays in `seq` order -> write LBA-sorted runs to HDD -> `hdd.flush()`, (2) bump versions & invalidate read cache, (3) persist `flushed_seq` + `journal_head` in alternating A/B `SuperblockManager`, (4) reclaim ring space via `journal.complete` and enqueue `read_after_write` promotions.
- **Clean shutdown (`engine.rs`):** Stop `TrickleFlusher` first, clear `promo_tx` (shared `Arc<Mutex<Option<SyncSender>>>` so `promo_thread` unblocks immediately), `flush_all_dirty()`, persist `FrequencySketch`, then write `FLAG_CLEAN_SHUTDOWN` superblock.
- **Named Pipe shutdown (`pipe.rs`):** All overlapped server reads/writes/accepts wait on `[io_event, shutdown_event]` so `PipeServer::shutdown()` never hangs.
- **Privilege split:** Keep `openwincache-svc` completely free of GUI crates; keep `allow_physical_access()` off by default.
- **Desktop processes never fight the installer:** the tray only starts the service on an explicit user click, and must signal the UI to exit *before* stopping the service (an open UI auto-starts a stopped service). Dev tooling launches the UI with `--no-tray`; never write the HKCU Run value from tests.
