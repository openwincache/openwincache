# OpenWinCache

**Make your secondary hard drive feel like an SSD — free, open-source, and safe.**

OpenWinCache uses a slice of spare space on your fast SSD as an intelligent cache for a slower secondary hard drive (such as a large game drive, media library, or project drive) on Windows 10 and Windows 11.

> **Beta Preview (v0.4 Beta)**
> OpenWinCache is in active beta testing. You can install the Windows Setup wizard from [GitHub Releases](https://github.com/openwincache/openwincache/releases), or try the **Virtual Sandbox** from source without touching any real drives. While in beta, always keep backups of important data on any drive you accelerate.

---

## Why Use OpenWinCache?

- **Faster load times on big hard drives:** Games, apps, and files you open often are automatically served from your SSD instead of waiting on a spinning hard drive, and your warm cache is remembered across restarts.
- **Faster, smoother file writing (Write-Back mode):** Optional Write-Back mode absorbs bursts on your SSD and writes them to the hard drive in large, smooth sequential sweeps so transfers stay fast without sudden stalls.
- **No risky changes to your hard drive:** Your secondary drive stays standard Windows NTFS. Your files are always yours, and turning off caching or uninstalling restores normal direct access.
- **Simple presets that fit how you use your PC:**
  - **Balanced** *(default)* — Learns what you open most often and keeps it fast.
  - **Gaming & Apps** — Prioritizes game assets, shaders, and app files while letting one-time large file copies pass through without pushing out your favorites.
  - **Media & Video** — Smooths out video playback and scrubbing with sequential read-ahead.
  - **Custom** — Fine-tune everything or pin/exclude specific folders and file types.
- **Easy tray icon & built-in updates:** A tiny system-tray icon shows cache status at a glance, the dashboard checks for and installs updates right inside the app, and closing the window shuts down the UI completely so your GPU and games are never affected.
- **Free & Open Source (GPLv3):** No subscriptions, no ads, and no hidden kernel drivers.

---

## Try It Safely in 1 Command (Virtual Sandbox)

You do **not** need a spare hard drive, administrator rights, or Visual Studio to try OpenWinCache. The built-in sandbox creates a temporary virtual hard drive and virtual SSD in memory, runs real caching and speed benchmarks, and cleans up everything the moment you close it.

### Prerequisites
- Windows 10 or Windows 11 (64-bit)
- [Rust (`rustup`)](https://rustup.rs/) installed

### 1. Set Up Your Local Environment

Clone the repository and run the one-step setup script in PowerShell:

```powershell
git clone https://github.com/openwincache/openwincache.git
cd openwincache
.\scripts\setup-dev.ps1
```

The setup script automatically detects your build tools (or downloads a self-contained portable toolchain inside `.toolchain/` without changing your Windows system settings) and verifies all tests pass.

### 2. Start the Virtual Sandbox (One Command)

```powershell
. .\scripts\dev-env.ps1
cargo dev
```

`cargo dev` automatically starts the virtual sandbox service in the background, opens the OpenWinCache desktop application (starting at the guided **First-Run Setup Wizard** where you choose your caching method, SSD target, hard drive, GB allocation, and workload priority), and shuts everything down cleanly the moment you close the window.

When running in production (`openwincache-svc --service`), you no longer need to pass disk or cache-file flags manually: the service starts cleanly and lets you configure everything through the desktop UI (saving your settings to `%ProgramData%\OpenWinCache\config.json`).

Other built-in commands:
- `cargo test-all` — Runs all automated tests, loopback iSCSI checks, speed benchmarks, and crash-recovery verification.
- `cargo run --release -p openwincache-cli -- perf-bench` — Runs the engine, unbuffered IOCP `CacheFileStore`, loopback iSCSI, and sustained Write-Back throughput & shutdown benchmark suite.
- `cargo dist` — Builds the final standalone `.exe` binaries in `target\release\`.
- `cargo installer` — Builds release binaries and packages a Windows Setup wizard (`target\installer\OpenWinCache-<version>-x64-Setup.exe`) using [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`winget install JRSoftware.InnoSetup`), including automatic Windows Service setup, seamless upgrades, and safe HDD restoration on uninstall.
- `cargo app` — *(Admin / VM testing only)* Builds and runs the real Windows Service + UI end-user workflow (starting in the Setup Wizard, or pass `-- --physical-disk <N> --cache-file <path>` to pre-configure), then stops & deletes the service and brings the disk back Online when you close the window.

*(Want to run CLI commands manually while the sandbox is open? In a second PowerShell window run `. .\scripts\dev-env.ps1`, then `cargo run -p openwincache-cli -- --sandbox status` or `cargo run -p openwincache-cli -- bench --addr 127.0.0.1:13260 --workload gaming`.)*

When you are done, nothing is left running and zero files or services remain on your computer. To remove the local build folder later, run `.\scripts\clean-dev.ps1`.

---

## Documentation for Developers & Contributors

- **[Architecture Guide](docs/ARCHITECTURE.md)** — How the user-mode iSCSI target, cache engine, S3-FIFO + frequency sketch, write-back journal, and Windows integration work under the hood.
- **[Testing & Crash-Fuzz Guide](docs/TESTING.md)** — How to run the virtual disk test suite, loopback iSCSI verifier, and 200+ iteration crash-injection integrity harness.
- **[Agent & Contributor Guide](AGENTS.md)** — Project conventions, safety guardrails, and build commands.

---

## License

OpenWinCache is licensed under the **GNU General Public License v3.0** — see [LICENSE](LICENSE).
