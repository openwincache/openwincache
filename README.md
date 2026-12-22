<div align="center">

<img src="docs/assets/logo.svg" alt="OpenWinCache logo" width="84" height="84" />

# OpenWinCache

### Free, open-source SSD caching for hard drives on Windows 10 and Windows 11

Speed up a secondary hard drive using spare space on your SSD, without formatting your drive or installing custom kernel drivers.

<p>
  <a href="https://github.com/openwincache/openwincache/releases/latest">
    <img src="docs/assets/download-windows.svg" alt="Download OpenWinCache for Windows" height="58" />
  </a>
</p>

<p>
  <a href="https://github.com/openwincache/openwincache/releases/latest"><img src="https://img.shields.io/github/v/release/openwincache/openwincache?label=latest%20release&color=0067C0" alt="Latest Release" /></a>
  <a href="https://github.com/openwincache/openwincache/releases"><img src="https://img.shields.io/github/downloads/openwincache/openwincache/total?color=2EA043" alt="Total Downloads" /></a>
  <a href="https://github.com/openwincache/openwincache/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/openwincache/openwincache/ci.yml?branch=main&label=CI" alt="CI Status" /></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%20%2F%2011%20(x64)-0078D4" alt="Windows 10 and 11 64-bit" />
  <a href="LICENSE"><img src="https://img.shields.io/github/license/openwincache/openwincache?color=blue" alt="GPLv3 License" /></a>
</p>

[Website](https://openwincache.github.io/) · [Download & Install](#download--install) · [Features](#what-it-does) · [Comparison](#how-it-compares) · [FAQ](#faq) · [Build from Source](#build-from-source-and-virtual-sandbox)

</div>

---

OpenWinCache uses spare space on your SSD to cache a slower secondary hard drive on Windows 10 and Windows 11, such as a Steam library, game drive, media archive, or project drive.

It is a free, open-source alternative to **PrimoCache**, **AMD StoreMI**, and **Intel Optane**. Your hard drive stays standard Windows NTFS, and there are no custom kernel drivers to install, so Secure Boot, Windows security features, and game anti-cheat keep working normally.

---

## Download & Install

1. Click **Download for Windows** above (or open [GitHub Releases](https://github.com/openwincache/openwincache/releases/latest)) and download the **`OpenWinCache-...-x64-Setup.exe`** installer.
2. Run the installer (administrator permission is required).
   > **Windows SmartScreen notice:** Because the installer is not code-signed yet, Windows may show *"Windows protected your PC"*. Click **More info → Run anyway**. You can also check the file hash against `SHA256SUMS.txt` on the release page.
3. Follow the setup wizard to choose where to store the cache on your SSD (a single file on any SSD, including `C:`, or a dedicated partition), pick your secondary hard drive, set the cache size, and choose a profile.

> As with any disk caching tool, keep backups of important files, especially if you turn on Write-Back mode.

---

## What It Does

- **Faster loading from hard drives:** Games, apps, and files you open often are automatically kept on your SSD so they load much faster. One-time large file copies will not push your frequently used files out of the cache, and your warm cache is remembered across restarts, sleep, and app updates.
- **Smoother writes with Write-Back and Defer-Write:** Optional Write-Back mode absorbs bursts of writes on your SSD and writes them to your hard drive in the background. You can set a defer-write delay (from Off up to 5 minutes) so repeated saves combine into one write and short-lived temporary files skip the hard drive.
- **No drive formatting:** Your hard drive stays standard NTFS. If you turn off caching or uninstall OpenWinCache, your drive goes straight back to normal direct access with all your files intact.
- **No custom kernel drivers:** Works with Secure Boot, Memory Integrity, and game anti-cheat without enabling test-signing mode.
- **Works with any hardware:** Runs on Intel and AMD PCs with any brand of NVMe or SATA SSD and internal hard drive.
- **Profiles and folder rules:**
  - **Balanced** *(default)*: Learns what you open most often and keeps it fast.
  - **Gaming & Apps**: Keeps game files, shaders, and apps warm while letting large one-time downloads pass straight through.
  - **Media & Video**: Uses read-ahead for smoother video playback and scrubbing.
  - **Custom**: Adjust cache settings and pin or exclude specific folders and file types.
- **Tray icon and built-in updates:** A small tray icon shows cache status at a glance, updates can be downloaded and installed inside the app, and closing the window shuts down the UI completely so it uses no GPU or memory while you play games.
- **Free and open source (GPLv3):** No subscriptions, trial limits, or telemetry.

---

## How It Compares

If you are looking for a free alternative to **PrimoCache**, **AMD StoreMI**, or **Windows Storage Spaces** tiering:

| Feature | **OpenWinCache** | **PrimoCache** | **AMD StoreMI** | **Windows Storage Spaces** |
| :--- | :---: | :---: | :---: | :---: |
| **Price & License** | Free, Open Source (GPLv3) | Paid | Free (AMD CPUs only) | Built into Windows |
| **Hardware Support** | Any Intel or AMD PC, any SSD + HDD | Any Intel or AMD PC | AMD chipsets only | Any (requires wiping drives) |
| **Custom Kernel Driver** | None | Yes | Yes | Built-in OS driver |
| **Keeps Existing NTFS Drive** | Yes | Yes | Partial | No (must create a new pool) |
| **SSD Read Cache** | Yes (persistent across restarts) | Yes | Yes | Tiered pools (manual setup) |
| **Write-Back + Defer-Write** | Yes | Yes | Read-only (v2) | Limited |
| **Pin / Exclude Folders** | Yes | No | No | No |
| **Caches Windows Boot Drive (`C:`)** | No (secondary drives only) | Yes | Yes | No |
| **RAM Caching** | No (relies on Windows file cache) | Yes | No | No |

OpenWinCache only caches **secondary drives** (such as `D:` or `E:`), not your `C:` Windows drive. Your SSD cache file can still live on `C:`.

---

## FAQ

<details>
<summary><strong>Can I cache my Windows C: drive?</strong></summary>

No. OpenWinCache only caches secondary hard drives (like `D:` or `E:`) because Windows needs to boot from `C:` before background services start. If Windows is already on an SSD (`C:`) and your games, media, or files are on a larger hard drive, you can put the SSD cache file on `C:` and accelerate the secondary drive.
</details>

<details>
<summary><strong>Will this format my hard drive or change my files?</strong></summary>

No. Your hard drive stays standard Windows NTFS. Turning off caching or uninstalling OpenWinCache brings the drive right back online as a normal disk.
</details>

<details>
<summary><strong>Does it work with Secure Boot, Memory Integrity, and game anti-cheat?</strong></summary>

Yes. OpenWinCache does not install any custom kernel drivers, so it works with Secure Boot, Windows security features, and anti-cheat systems out of the box.
</details>

<details>
<summary><strong>Is Write-Back mode safe if power goes out?</strong></summary>

Pending writes are stored in a checksummed journal on your SSD and flushed automatically on shutdown, sleep, or manual flush. If a lot is still pending when Windows shuts down, the rest stays safely in the journal and is finished on the next start. Even so, Write-Through mode is the safest option if you do not use a UPS, and you should always keep backups of important files.
</details>

<details>
<summary><strong>Does it work on Intel PCs and any SSD or HDD brand?</strong></summary>

Yes. It works on any 64-bit Windows 10 or Windows 11 PC with any NVMe or SATA SSD and internal hard drive.
</details>

---

## Build from Source and Virtual Sandbox

You do not need a spare hard drive, administrator rights, or Visual Studio to try OpenWinCache from source. The built-in Virtual Sandbox creates a temporary hard drive and SSD in memory and cleans up when you close it.

### Prerequisites
- Windows 10 or Windows 11 (64-bit)
- [Rust (`rustup`)](https://rustup.rs/)

### 1. Set Up the Dev Environment

```powershell
git clone https://github.com/openwincache/openwincache.git
cd openwincache
.\scripts\setup-dev.ps1
```

`setup-dev.ps1` detects MSVC or downloads a portable toolchain into `.toolchain/` without changing system settings, then runs the test suite.

### 2. Run the Virtual Sandbox and Desktop App

```powershell
. .\scripts\dev-env.ps1
cargo dev
```

`cargo dev` starts the sandbox service, opens the app at the First-Run Setup Wizard, and shuts everything down when you close the window.

### Developer Commands

- `cargo test-all`: Runs unit/integration tests, loopback iSCSI checks, speed benchmarks, and crash-recovery tests.
- `cargo run --release -p openwincache-cli -- perf-bench`: Runs engine, IOCP `CacheFileStore`, loopback iSCSI, and sustained Write-Back throughput benchmarks.
- `cargo dist`: Builds release `.exe` binaries in `target\release\`.
- `cargo installer`: Builds release binaries and packages the Windows Setup wizard (`target\installer\OpenWinCache-<version>-x64-Setup.exe`) using [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`winget install JRSoftware.InnoSetup`).
- `cargo app`: *(Admin / VM testing only)* Builds and runs the real Windows Service + UI workflow, then stops and removes the temporary service and brings the disk back Online on exit.

While the sandbox is open, you can also run CLI commands in another PowerShell window after `. .\scripts\dev-env.ps1`, such as `cargo run -p openwincache-cli -- --sandbox status` or `cargo run -p openwincache-cli -- bench --addr 127.0.0.1:13260 --workload gaming`.

To remove local build artifacts later, run `.\scripts\clean-dev.ps1`.

---

## Documentation and Community

- **[Architecture Guide](docs/ARCHITECTURE.md)**: Technical details on the cache engine, loopback iSCSI target, write-back journal, and Windows service design.
- **[Testing Guide](docs/TESTING.md)**: Virtual disk test suite, loopback iSCSI verifier, and crash-injection tests.
- **[Contributing Guide](CONTRIBUTING.md)** and **[Contributor Rules](AGENTS.md)**: Project conventions, safety rules, and PR workflow.
- **[Security Policy](SECURITY.md)**: How to report security issues privately.
- **[GitHub Discussions](https://github.com/openwincache/openwincache/discussions)**: Questions, benchmarks, and feature ideas.

---

## License

OpenWinCache is licensed under the **GNU General Public License v3.0**. See [LICENSE](LICENSE).
