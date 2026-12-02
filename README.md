<div align="center">

<img src="docs/assets/logo.svg" alt="OpenWinCache logo" width="84" height="84" />

# OpenWinCache

### Free, open-source SSD caching for hard drives on Windows 10 & Windows 11

Make your secondary HDD feel like an SSD with automatic read and write-back caching — **no custom kernel drivers**, **no drive reformatting**, and **100% open-source (GPLv3)**.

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

[Download & Install](#download--install) · [Features](#why-use-openwincache) · [Comparison](#how-openwincache-compares) · [FAQ](#frequently-asked-questions) · [Build & Sandbox](#try-it-safely-from-source-virtual-sandbox)

</div>

---

**OpenWinCache** uses a slice of spare space on any NVMe or SATA SSD as an intelligent, block-level cache for a slower secondary hard drive — such as a large **Steam / game library**, **media drive**, or **project HDD** — on Windows 10 and Windows 11.

Built in Rust as a free, open-source alternative to **PrimoCache**, **AMD StoreMI**, and **Intel Optane / Rapid Storage Technology (RST)** (and similar in spirit to Linux **bcache** / **lvmcache**), OpenWinCache runs entirely in user mode through Windows' built-in iSCSI initiator. That means **zero custom kernel drivers**, full **Secure Boot, Memory Integrity (HVCI), and anti-cheat compatibility**, and your hard drive stays **untouched standard NTFS**.

---

## Download & Install

No command line or developer tools required:

1. Click **Download for Windows** above (or visit [GitHub Releases](https://github.com/openwincache/openwincache/releases/latest)) and download the **`OpenWinCache-...-x64-Setup.exe`** installer.
2. Run the Setup wizard *(administrator rights required)*.
   > **Note on Windows SmartScreen:** Because OpenWinCache is a free community open-source project without a paid EV code-signing certificate yet, Windows may show *"Windows protected your PC"*. Click **More info → Run anyway** (you can also verify the installer against `SHA256SUMS.txt` on the release page, or inspect the public GitHub Actions build).
3. Follow the guided **First-Run Setup Wizard** to pick your SSD cache location (a single file on any SSD, including `C:`, or a dedicated partition), your secondary hard drive, cache size, and workload preset.

> **Tip:** As with any disk caching software—especially when enabling Write-Back mode—keep regular backups of irreplaceable files.

---

## Why Use OpenWinCache?

- **SSD-like load times on large hard drives:** Games, apps, shaders, and frequently accessed files are automatically served from your SSD. A scan-resistant **S3-FIFO + frequency sketch** policy prevents one-time bulk copies from evicting your favorite files, and your **warm cache persists across restarts, sleep, and updates**.
- **Faster, smoother writes with Write-Back & Defer-Write:** Optional **Write-Back mode** absorbs bursty writes on your SSD with a configurable **defer-write delay** (from Off up to 5 minutes) so repeated edits coalesce into sequential HDD sweeps and short-lived temporary files never touch the hard drive.
- **No custom kernel drivers (HVCI & Secure Boot safe):** Runs as a user-mode Windows service over loopback iSCSI (`msiscsi.sys`). No kernel BSOD risk, no test-signing mode, and compatible with modern game anti-cheat and Windows Core Isolation.
- **Non-destructive & hardware-agnostic:** Works with any brand of Intel/AMD CPU, NVMe/SATA SSD, and internal HDD. Your secondary drive remains **standard Windows NTFS**—disabling caching or uninstalling restores normal direct access immediately.
- **Simple workload presets & fine-grained rules:**
  - **Balanced** *(default)* — Automatically learns what you open most often and keeps it fast.
  - **Gaming & Apps** — Prioritizes game assets, shaders, and app files while bypassing one-time sequential transfers.
  - **Media & Video** — Smooths video playback and timeline scrubbing with sequential read-ahead.
  - **Custom** — Tune cache sizing, write-back defer delay, and pin or exclude specific folders and file extensions.
- **Lightweight Fluent 2 UI, tray icon & in-app updates:** Native Windows 11 look with dark/light mode, a tiny system-tray status icon, and one-click in-app updates. Closing the UI window exits it completely so your GPU and games have zero overhead.
- **100% Free & Open Source (GPLv3):** No trial limits, no subscriptions, no telemetry, and full crash-recovery verification in CI.

---

## How OpenWinCache Compares

Looking for a **free PrimoCache alternative**, an **AMD StoreMI alternative on Windows 11**, or **bcache for Windows**? Here is how OpenWinCache compares honestly to other Windows SSD caching options:

| Feature | **OpenWinCache** | **PrimoCache** | **AMD StoreMI** | **Windows Storage Spaces** |
| :--- | :---: | :---: | :---: | :---: |
| **Price & License** | Free · Open Source (GPLv3) | Paid (Proprietary) | Free · AMD CPUs only | Built into Windows |
| **Hardware Support** | Any Intel / AMD · Any SSD + HDD | Any Intel / AMD | AMD chipsets only | Any (requires wiping drives) |
| **Custom Kernel Driver** | **None** (user-mode loopback iSCSI) | Yes (kernel filter driver) | Yes (kernel driver) | Built-in OS driver |
| **Keeps Existing NTFS Intact** | **Yes** (non-destructive) | Yes | Partial / tiering metadata | No (requires pool creation) |
| **Read Cache (SSD → HDD)** | **Yes** (persistent S3-FIFO) | Yes | Yes | Tiered pools (CLI setup) |
| **Write-Back + Defer-Write** | **Yes** (configurable delay) | Yes | Read-only (v2) | Limited (write-back cache) |
| **Per-Folder Pin / Exclude Rules** | **Yes** | No (block-only) | No | No |
| **Caches OS Boot Drive (`C:`)** | **No** *(secondary drives only)* | Yes | Yes | No |
| **RAM (L1) Caching** | No *(uses Windows file cache)* | Yes | No | No |

> **Honest scope note:** OpenWinCache is purpose-built for **secondary hard drives** (e.g., `D:`, `E:` game libraries, media, and project drives) because a user-mode Windows service starts after `C:` mounts. Your SSD cache file (`cache.owc`), however, **can** live on your `C:` SSD.

---

## Frequently Asked Questions

<details>
<summary><strong>Can OpenWinCache accelerate my Windows C: boot drive?</strong></summary>

No. Because OpenWinCache runs cleanly in user mode without a custom kernel boot driver, it only caches **secondary (non-`C:`) hard drives**. Most modern PCs already run Windows on an SSD (`C:`) and keep a large HDD (`D:` / `E:`) for games, videos, and projects—which is the exact setup OpenWinCache is designed for. Your SSD cache file (`cache.owc`) can safely live on `C:` (with an automatic free-space guardrail).
</details>

<details>
<summary><strong>Will OpenWinCache format my hard drive or lock my files into a proprietary format?</strong></summary>

No. Your hard drive stays **standard, untouched Windows NTFS**. OpenWinCache temporarily takes the backing physical disk offline and exposes it through the local Windows iSCSI target while caching is active. If you disable caching or uninstall OpenWinCache, your drive is brought straight back online with all your files intact.
</details>

<details>
<summary><strong>Does it work with Secure Boot, Memory Integrity (HVCI), and game anti-cheat?</strong></summary>

Yes. OpenWinCache installs **zero custom kernel drivers** and relies strictly on Microsoft's inbox `msiscsi.sys` driver, so it does not require test-signing mode or disabling Windows security features.
</details>

<details>
<summary><strong>Is Write-Back mode safe during power outages or crashes?</strong></summary>

OpenWinCache uses an on-SSD write-back journal protected by CRC32C checksums and alternating A/B superblocks, tested continuously against a 200+ iteration crash-injection fuzzer. On clean shutdown or sleep, pending writes flush automatically to the HDD. That said, **Write-Through mode** is the safest choice if you don't have a UPS, and you should always keep backups of critical data.
</details>

<details>
<summary><strong>Does it work on Intel PCs or with any SSD and HDD brand?</strong></summary>

Yes. Unlike AMD StoreMI or Intel Optane Memory, OpenWinCache is completely hardware-agnostic and works on any 64-bit Windows 10 or Windows 11 system with any NVMe/SATA SSD and internal HDD.
</details>

---

## Try It Safely from Source (Virtual Sandbox)

Want to test or contribute **without touching any real drives, administrator rights, or Visual Studio**? OpenWinCache includes an in-memory **Virtual Sandbox** that simulates a hard drive and SSD, runs real caching and speed benchmarks, and cleans up everything the moment you close it.

### Prerequisites
- Windows 10 or Windows 11 (64-bit)
- [Rust (`rustup`)](https://rustup.rs/) installed

### 1. Set Up Your Local Environment

```powershell
git clone https://github.com/openwincache/openwincache.git
cd openwincache
.\scripts\setup-dev.ps1
```

`setup-dev.ps1` auto-detects MSVC or installs a self-contained portable toolchain inside `.toolchain/` without altering your Windows settings, then verifies the test suite.

### 2. Launch the Virtual Sandbox + Desktop UI

```powershell
. .\scripts\dev-env.ps1
cargo dev
```

`cargo dev` starts the virtual sandbox service in the background, opens the desktop UI (starting at the First-Run Setup Wizard), and shuts everything down cleanly when you close the window.

### Useful Developer Commands

- `cargo test-all` — Runs workspace unit/integration tests, loopback iSCSI checks, speed benchmarks, and 200+ iteration crash-recovery verification.
- `cargo run --release -p openwincache-cli -- perf-bench` — Runs engine, unbuffered IOCP `CacheFileStore`, loopback iSCSI, and sustained Write-Back throughput & shutdown benchmarks.
- `cargo dist` — Builds standalone release `.exe` binaries in `target\release\`.
- `cargo installer` — Builds release binaries and packages the Windows Setup wizard (`target\installer\OpenWinCache-<version>-x64-Setup.exe`) using [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`winget install JRSoftware.InnoSetup`).
- `cargo app` — *(Admin / VM testing only)* Builds and runs the real Windows Service + UI workflow, then stops/deletes the temporary service and restores the disk Online on close.

*(While the sandbox is running, you can also run CLI commands in a second PowerShell window after `. .\scripts\dev-env.ps1`, e.g. `cargo run -p openwincache-cli -- --sandbox status` or `cargo run -p openwincache-cli -- bench --addr 127.0.0.1:13260 --workload gaming`.)*

To remove local build artifacts later, run `.\scripts\clean-dev.ps1`.

---

## Documentation & Community

- **[Architecture Guide](docs/ARCHITECTURE.md)** — Deep dive into the user-mode iSCSI target, S3-FIFO + frequency sketch engine, write-back journal, IOCP I/O core, and Windows service integration.
- **[Testing & Crash-Fuzz Guide](docs/TESTING.md)** — Virtual disk test suite, loopback iSCSI verifier, and crash-injection integrity harness.
- **[Contributing Guide](CONTRIBUTING.md)** & **[Agent / Contributor Rules](AGENTS.md)** — Conventions, safety guardrails, and PR workflow.
- **[Security Policy](SECURITY.md)** — Private vulnerability reporting guidelines.
- **[GitHub Discussions](https://github.com/openwincache/openwincache/discussions)** — Ask questions, share benchmarks, or suggest features.

---

## License

OpenWinCache is licensed under the **GNU General Public License v3.0** — see [LICENSE](LICENSE).
