# OpenWinCache — Virtual Sandbox & Testing Guide

All local automated tests, benchmarks, and crash-fuzz suites run in **Virtual Sandbox Mode** without administrator privileges, without touching any physical disk (`\\.\PhysicalDriveN`), and without modifying Windows Services, registry keys, or `MSiSCSI` settings.

---

## 1. How Zero-Touch Virtual Testing Works

- **`VirtualDisk` (`crates/engine/src/backend/virtual_dev.rs`):** Simulates a physical HDD in memory or an auto-deleted `tempfile` (`delete-on-close`), with configurable seek latency, bandwidth throttling, SMR write-stall spikes, volatile write cache (power-loss simulation), and `FaultController` (`fail_after_writes`, `crash_now`, `drop_unflushed_and_reset`). `Backing::Sparse` stores only what was written, so multi-TiB disks cost almost no memory.
- **`VirtualCacheStore`:** Simulates an SSD cache store with configurable latency, TBW wear counter, and fault injection.
- **`IscsiInitiatorClient` (`crates/engine/src/iscsi/initiator.rs`):** A real RFC 3720 loopback TCP iSCSI initiator client used to test discovery, login, SCSI inquiry/capacity, multi-R2T writes, FUA, `SYNCHRONIZE CACHE`, and read caching without touching Windows' `MSiSCSI` service. It rejects responses larger than requested (residual overflow) and can queue many reads at once (`read_blocks_queued`), as Windows does.
- **Physical Access Guard (`windows_disk.rs`):** `allow_physical_access()` defaults to `false`, causing any accidental call to `PhysicalDiskBackend::open`, `list_physical_disks`, `set_disk_offline`, or `DedicatedPartitionStore::open` to fail with `PermissionDenied`.

---

## 2. Running the Automated Test Suite

First activate the session environment (needed if using the portable GNU toolchain):

```powershell
. .\scripts\dev-env.ps1
cargo test-all
```

Or run only the Rust unit/integration test suite with `cargo test --workspace`, or launch the interactive dev sandbox + UI with `cargo dev`.

### Test Suites Included

| Crate / File | What It Verifies |
|---|---|
| `crates/protocol/tests/` | Concurrent Named Pipe clients, non-blocking shutdown, duplicate server rejection, token-elevation enforcement, elevated-helper allowlist, command-line quoting and result pipe, SCM query/stop safety, single-instance mutex/events |
| `crates/engine` unit tests (`--lib`) | 4 KiB aligned buffer pool, virtual device fault/power-loss models, physical-disk guard denial, unbuffered IOCP `CacheFileStore` roundtrip + pipelined `write_batch`, S3-FIFO eviction & index serialization, decaying frequency sketch, A/B superblock failover, interval/rule precedence, journal wrap/UNMAP/recovery, O(N) batch coalescing |
| `crates/engine/tests/cache_engine_tests.rs` | Write-through read promotion & write invalidation, persistent index reload & crash fencing, clean shutdown fast-path (zero idle HDD flush/seeks), coalesced multi-block hits & cold misses, Gaming/Media/Balanced profiles, priority-aware pre-warm & cancel, Write-Back 3-tier hits & HDD fingerprint guard |
| `crates/engine/tests/iscsi_loopback_tests.rs` | Full RFC 3720 Discovery, Login, Inquiry + VPD pages, Mode Sense, Report Luns, Read Capacity, 128 KiB R2T Write + FUA + Sync + UNMAP, and cold-vs-warm latency speedup |
| `crates/engine/tests/windows_compat_tests.rs` | Windows-style behavior: short SCSI allocation lengths, optimal transfer length and sequential read splitting, queued reads served in parallel, 5 TiB (512-byte sector) and 20 TiB (4K sector) disks in both cache modes including restart |
| `crates/engine/tests/crash_fuzz_tests.rs` | **220 randomized crash iterations** with overlapping unaligned writes (512 B–80 KiB), fault injection mid-write and mid-flush, volatile HDD power-loss, recovery, and full-disk CRC32C/generation verification (0 errors required) |
| `crates/engine/tests/power_loss_tests.rs` | Partial read-cache survival after power loss, checksum rejection of reused slots, checkpoints under load, bounded shutdown, resizing or changing mode with pending writes, a real cache file, and 240 randomized power cuts of **both** devices with concurrent I/O, comparing every cached byte with the HDD |
| `crates/service`, `crates/tray`, `crates/ui` | Config persistence, sandbox runtime lifecycle & rollback, IPC drive/rule validation, tray icon rendering, one-prompt elevation flow and pending changes, in-app updater SemVer/SHA-256/notes parsing, and dashboard `SpeedupSmoother` |

---

## 3. Interactive CLI Benchmarks & Crash-Fuzz

Start the sandbox service in terminal 1:

```powershell
. .\scripts\dev-env.ps1
.\scripts\dev-sandbox.ps1 -HddMb 64 -CacheMb 16 -HddLatencyMs 4 -Port 13260
```

Run checks and benchmarks in terminal 2:

```powershell
. .\scripts\dev-env.ps1

# Verify full iSCSI loopback protocol flow
cargo run -p openwincache-cli -- iscsi-test --addr 127.0.0.1:13260

# Benchmark cold vs warm speeds (gaming | media | mixed | scan)
cargo run -p openwincache-cli -- bench --addr 127.0.0.1:13260 --workload gaming
cargo run -p openwincache-cli -- bench --addr 127.0.0.1:13260 --workload media

# Live telemetry and profile switching
cargo run -p openwincache-cli -- --sandbox status
cargo run -p openwincache-cli -- --sandbox profile media
cargo run -p openwincache-cli -- --sandbox mode write-back
cargo run -p openwincache-cli -- --sandbox flush

# Standalone throughput & shutdown benchmark (engine, IOCP CacheFileStore, loopback iSCSI, Write-Back)
cargo run --release -p openwincache-cli -- perf-bench

# Standalone crash-fuzz harness (custom iteration count)
cargo run -p openwincache-cli -- crash-fuzz --iterations 200

# Clean shutdown (exits service with zero leftover state)
cargo run -p openwincache-cli -- --sandbox shutdown
```

---

## 4. Live Windows Test (GitHub Actions Only)

The virtual sandbox tests our iSCSI target with our own client. The CI job `live-windows-test` covers what it cannot: the real installer, the real service, the Microsoft initiator (`msiscsi.sys`), `PhysicalDiskBackend`, and NTFS. It runs `scripts/ci-live-windows-test.ps1` on a GitHub-hosted runner, a VM that is deleted after the job. The script refuses to run anywhere else.

The "hard drive" is a 3 TB expandable VHDX with one partition at the start and one beyond the 2 TB boundary. Files are read without Windows' RAM cache and compared by SHA-256 after each step:

1. Silent install, then setup in write-back mode over the same named pipe the desktop app uses.
2. Repeated reads (must come from the cache), new writes, and an explicit flush.
3. A normal stop and start. The drive letters must return to the original drive. The cache starts empty afterwards, because Windows writes NTFS metadata when it mounts that drive.
4. The service is killed while files are being written. Windows must restart it and reconnect to the disk within 30 seconds, the program writing the files must continue without an error, and every file that was flushed must survive.
5. Clean stop, `chkdsk`, and files changed while the cache is off (the cache must not serve old content).
6. Upgrade over the running version, then uninstall with writes still pending. The drive must come back Online, with no iSCSI connection left behind.

When the job fails, download `live-windows-test-logs` from the workflow run (setup logs, service log, disk state, and Windows event log).

Runners use Windows Server, whose default SAN policy keeps new iSCSI disks offline. The script sets `OnlineAll`, the default on desktop Windows.

---

## 5. Remaining Manual Validation (Disposable VM Only)

The live test does **not** cover reboots, sleep, real power loss, or real hard drive speed. When a bug is found on real Windows, add the request pattern that triggered it to `windows_compat_tests.rs`.

Before any production beta release, Phase 0 real-OS integration should be validated inside a **disposable Windows 10/11 VM with an attached secondary VHDX disk** (never on a developer's primary host):
1. Attach a dummy NTFS VHDX as `PhysicalDrive1`. Use a dynamically expanding VHDX larger than 2 TB so large-disk handling is covered.
2. Verify `openwincache-svc --console-prod --physical-disk 1 --cache-file C:\temp\cache.owc --attach-msiscsi` mounts via `msiscsi.sys` cleanly.
3. Run `chkdsk` after clean service shutdown, abrupt `taskkill /F`, Windows reboot (`SERVICE_CONTROL_PRESHUTDOWN`), and Sleep/Modern Standby resume.
4. Confirm Secure Boot + HVCI enabled behavior and verify `openwincache-cli recover --disk 1 --confirm-physical-disk` restores `PhysicalDrive1` Online.
