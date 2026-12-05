//! Workspace task runner (`cargo dev`, `cargo app`, `cargo test-all`, `cargo dist`).

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use openwincache_protocol::{pipe, IpcRequest, IpcResponse, DEFAULT_PIPE_NAME, SANDBOX_PIPE_NAME};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Parser)]
#[command(name = "xtask", about = "OpenWinCache workspace task runner")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Build debug service + UI and launch the desktop UI starting at the Welcome screen
    Dev {
        /// Pre-start the virtual sandbox service and skip the Welcome screen
        #[arg(long)]
        auto_sandbox: bool,
        #[arg(long, default_value_t = 64)]
        hdd_mb: u64,
        #[arg(long, default_value_t = 16)]
        cache_mb: u64,
        #[arg(long, default_value_t = 4)]
        hdd_latency_ms: u64,
        #[arg(long, default_value_t = 13260)]
        port: u16,
        #[arg(long)]
        write_back: bool,
        #[arg(long)]
        software_renderer: bool,
        /// Skip both the Welcome screen and Setup Wizard, auto-starting with default sandbox config
        #[arg(long)]
        skip_setup: bool,
    },
    /// Build and run the real Windows Service + UI end-user workflow; removes service & restores disk on close (Admin required)
    App {
        /// Optional secondary physical disk number (otherwise configured via Setup Wizard)
        #[arg(long)]
        physical_disk: Option<u32>,
        /// Optional cache file path (otherwise configured via Setup Wizard)
        #[arg(long)]
        cache_file: Option<PathBuf>,
        #[arg(long, default_value_t = 1024)]
        cache_mb: u64,
        #[arg(long)]
        write_back: bool,
        /// Build debug instead of release binaries
        #[arg(long)]
        debug: bool,
        #[arg(long)]
        software_renderer: bool,
    },
    /// Run all workspace tests plus live sandbox iSCSI, benchmark, and crash-fuzz checks
    Test {
        #[arg(long, default_value_t = 200)]
        iterations: usize,
    },
    /// Build optimized release binaries (openwincache-svc, openwincache-cli, openwincache-ui, openwincache-tray)
    Dist,
    /// Build release binaries and package the Windows Setup installer (Inno Setup 6)
    Installer {
        /// Override installer version (defaults to workspace version in Cargo.toml)
        #[arg(long)]
        version: Option<String>,
        /// Skip running `cargo build --release` and package existing binaries
        #[arg(long)]
        skip_build: bool,
    },
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn cargo_exe() -> String {
    std::env::var("CARGO").unwrap_or_else(|_| "cargo".into())
}

fn run_checked(cmd: &mut Command, label: &str) -> Result<()> {
    let status = cmd.status().with_context(|| format!("failed to launch {label}"))?;
    if !status.success() {
        bail!("{label} exited with {status}");
    }
    Ok(())
}

fn build_pkgs(root: &Path, pkgs: &[&str], release: bool) -> Result<()> {
    let mut cmd = Command::new(cargo_exe());
    cmd.current_dir(root).arg("build");
    if release {
        cmd.arg("--release");
    }
    for p in pkgs {
        cmd.arg("-p").arg(p);
    }
    run_checked(&mut cmd, "cargo build")
}

fn bin_path(root: &Path, release: bool, name: &str) -> PathBuf {
    root.join("target")
        .join(if release { "release" } else { "debug" })
        .join(format!("{name}.exe"))
}

fn wait_for_pipe(pipe_name: &str, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if matches!(pipe::request(pipe_name, &IpcRequest::Ping, Duration::from_millis(500)), Ok(IpcResponse::Pong)) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    bail!("timed out waiting for service pipe {pipe_name}");
}

struct SandboxGuard {
    child: Child,
    pipe_name: String,
    cleaned: bool,
}

impl SandboxGuard {
    fn spawn(
        svc_exe: &Path,
        pipe_name: &str,
        hdd_mb: u64,
        cache_mb: u64,
        hdd_latency_ms: u64,
        port: u16,
        write_back: bool,
        temp_file: bool,
        await_setup: bool,
    ) -> Result<Self> {
        let mut cmd = Command::new(svc_exe);
        cmd.arg("--sandbox")
            .arg("--hdd-mb").arg(hdd_mb.to_string())
            .arg("--cache-mb").arg(cache_mb.to_string())
            .arg("--hdd-latency-ms").arg(hdd_latency_ms.to_string())
            .arg("--port").arg(port.to_string())
            .arg("--pipe").arg(pipe_name);
        if write_back {
            cmd.arg("--write-back");
        }
        if temp_file {
            cmd.arg("--temp-file");
        }
        if await_setup {
            cmd.arg("--await-setup");
        }
        let child = cmd.spawn().with_context(|| format!("failed to spawn {}", svc_exe.display()))?;
        let mut guard = SandboxGuard { child, pipe_name: pipe_name.to_string(), cleaned: false };
        wait_for_pipe(pipe_name, Duration::from_secs(10))?;
        guard.cleaned = false;
        Ok(guard)
    }

    fn shutdown(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        let _ = pipe::request(&self.pipe_name, &IpcRequest::Shutdown, Duration::from_secs(2));
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for SandboxGuard {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct RealServiceGuard {
    service_name: String,
    cli_exe: PathBuf,
    disk_num: Option<u32>,
    cleaned: bool,
}

impl RealServiceGuard {
    fn install_and_start(
        svc_exe: &Path,
        cli_exe: &Path,
        disk_num: Option<u32>,
        cache_file: Option<&Path>,
        cache_mb: u64,
        write_back: bool,
    ) -> Result<Self> {
        let service_name = "OpenWinCache".to_string();
        let mut bin_path = if let (Some(disk), Some(cf)) = (disk_num, cache_file) {
            let mut s = format!(
                "\"{}\" --service --physical-disk {} --cache-file \"{}\" --prod-cache-mb {} --attach-msiscsi",
                svc_exe.display(),
                disk,
                cf.display(),
                cache_mb
            );
            if write_back {
                s.push_str(" --write-back");
            }
            s
        } else {
            format!("\"{}\" --service --await-setup", svc_exe.display())
        };
        let _ = &mut bin_path;

        run_checked(
            Command::new("sc.exe")
                .args(["create", &service_name])
                .args(["binPath=", &bin_path])
                .args(["start=", "demand"])
                .args(["depend=", "MSiSCSI"])
                .args(["DisplayName=", "OpenWinCache Temporary Test Service"]),
            "sc.exe create",
        )?;

        let guard = RealServiceGuard {
            service_name: service_name.clone(),
            cli_exe: cli_exe.to_path_buf(),
            disk_num,
            cleaned: false,
        };

        run_checked(Command::new("sc.exe").arg("start").arg(&service_name), "sc.exe start")?;
        wait_for_pipe(DEFAULT_PIPE_NAME, Duration::from_secs(15))?;
        Ok(guard)
    }

    fn cleanup(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        let active_disk = self.disk_num.or_else(|| {
            match pipe::request(DEFAULT_PIPE_NAME, &IpcRequest::GetSetupState, Duration::from_secs(2)) {
                Ok(IpcResponse::SetupState(st)) => st.config.map(|c| c.target_hdd_disk),
                _ => None,
            }
        });
        println!("==> Stopping and removing temporary Windows Service '{}'...", self.service_name);
        let _ = pipe::request(DEFAULT_PIPE_NAME, &IpcRequest::Shutdown, Duration::from_secs(3));
        let _ = Command::new("sc.exe").args(["stop", &self.service_name]).status();
        for _ in 0..30 {
            let out = Command::new("sc.exe").args(["query", &self.service_name]).output();
            if let Ok(o) = out {
                let s = String::from_utf8_lossy(&o.stdout);
                if s.contains("STOPPED") {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let _ = Command::new("sc.exe").args(["delete", &self.service_name]).status();
        if let Some(d) = active_disk {
            println!("==> Restoring PhysicalDrive{d} Online...");
            let _ = Command::new(&self.cli_exe)
                .args(["recover", "--disk", &d.to_string(), "--confirm-physical-disk"])
                .status();
        }
    }
}

impl Drop for RealServiceGuard {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn launch_ui_and_wait(ui_exe: &Path, sandbox: bool, software_renderer: bool, stop: &Arc<AtomicBool>) -> Result<()> {
    let mut cmd = Command::new(ui_exe);
    // Dev sessions must leave zero lingering processes: never spawn the tray icon from here.
    cmd.arg("--no-tray");
    if sandbox {
        cmd.arg("--sandbox");
    }
    if software_renderer {
        cmd.arg("--software-renderer");
    }
    let mut child = cmd.spawn().with_context(|| format!("failed to launch {}", ui_exe.display()))?;
    while !stop.load(Ordering::SeqCst) {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                eprintln!("UI exited with status {status}");
            }
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let root = workspace_root();
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    let _ = ctrlc::set_handler(move || {
        s2.store(true, Ordering::SeqCst);
    });

    match cli.cmd {
        Cmd::Dev {
            auto_sandbox,
            hdd_mb,
            cache_mb,
            hdd_latency_ms,
            port,
            write_back,
            software_renderer,
            skip_setup,
        } => {
            println!("==> Building debug service + UI...");
            build_pkgs(&root, &["openwincache-service", "openwincache-ui"], false)?;
            let svc_exe = bin_path(&root, false, "openwincache-svc");
            let ui_exe = bin_path(&root, false, "openwincache-ui");
            let pipe_name = SANDBOX_PIPE_NAME;

            if auto_sandbox || skip_setup {
                println!(
                    "==> Starting virtual sandbox service (HDD={hdd_mb}MiB @ {hdd_latency_ms}ms, Cache={cache_mb}MiB, Port={port}, wizard={})...",
                    !skip_setup
                );
                let mut svc = SandboxGuard::spawn(
                    &svc_exe,
                    pipe_name,
                    hdd_mb,
                    cache_mb,
                    hdd_latency_ms,
                    port,
                    write_back,
                    false,
                    !skip_setup,
                )?;
                println!("==> Launching desktop UI (closing the window shuts down the sandbox cleanly)...");
                launch_ui_and_wait(&ui_exe, true, software_renderer, &stop)?;
                svc.shutdown();
            } else {
                println!("==> Launching desktop UI at the Welcome screen (closing the window cleans up any UI-started sandbox)...");
                launch_ui_and_wait(&ui_exe, false, software_renderer, &stop)?;
                if stop.load(Ordering::SeqCst) {
                    // If interrupted via Ctrl+C, ensure any UI-launched sandbox exits cleanly too.
                    let _ = pipe::request(pipe_name, &IpcRequest::Shutdown, Duration::from_secs(2));
                }
            }
            println!("==> Dev session closed cleanly.");
        }
        Cmd::App {
            physical_disk,
            cache_file,
            cache_mb,
            write_back,
            debug,
            software_renderer,
        } => {
            if !pipe::is_current_process_elevated() {
                bail!(
                    "`cargo app` installs a temporary Windows Service and requires an Administrator PowerShell.\n\
                     - To run the real Windows Service workflow (VM/test machine recommended): open PowerShell as Administrator, run `. .\\scripts\\dev-env.ps1`, then run `cargo app`.\n\
                     - To try the desktop UI safely without Administrator rights or touching physical disks: run `cargo dev`."
                );
            }
            let release = !debug;
            let mode_label = if release { "release" } else { "debug" };
            println!("==> Building {mode_label} binaries (service, cli, ui)...");
            build_pkgs(&root, &["openwincache-service", "openwincache-cli", "openwincache-ui"], release)?;
            let svc_exe = bin_path(&root, release, "openwincache-svc");
            let cli_exe = bin_path(&root, release, "openwincache-cli");
            let ui_exe = bin_path(&root, release, "openwincache-ui");

            println!("==> Installing & starting temporary Windows Service...");
            let mut guard = RealServiceGuard::install_and_start(
                &svc_exe,
                &cli_exe,
                physical_disk,
                cache_file.as_deref(),
                cache_mb,
                write_back,
            )?;
            println!("==> Launching desktop UI (closing the window stops & removes the service and restores any cached disk Online)...");
            launch_ui_and_wait(&ui_exe, false, software_renderer, &stop)?;
            guard.cleanup();
            println!("==> App session closed and cleaned up.");
        }
        Cmd::Test { iterations } => {
            println!("==> Running cargo test --workspace...");
            run_checked(Command::new(cargo_exe()).current_dir(&root).args(["test", "--workspace"]), "cargo test")?;

            println!("==> Building service + cli for end-to-end sandbox verification...");
            build_pkgs(&root, &["openwincache-service", "openwincache-cli"], false)?;
            let svc_exe = bin_path(&root, false, "openwincache-svc");
            let cli_exe = bin_path(&root, false, "openwincache-cli");

            let port = 13261;
            let pipe_name = format!(r"\\.\pipe\openwincache-xtask-test-{}", std::process::id());
            let mut svc = SandboxGuard::spawn(&svc_exe, &pipe_name, 32, 8, 4, port, false, false, false)?;

            run_checked(Command::new(&cli_exe).args(["--pipe", &pipe_name, "status"]), "cli status")?;
            run_checked(Command::new(&cli_exe).args(["iscsi-test", "--addr", &format!("127.0.0.1:{port}")]), "cli iscsi-test")?;
            run_checked(Command::new(&cli_exe).args(["bench", "--addr", &format!("127.0.0.1:{port}"), "--workload", "gaming"]), "cli bench")?;
            run_checked(Command::new(&cli_exe).args(["--pipe", &pipe_name, "status"]), "cli status (warm)")?;
            svc.shutdown();

            run_checked(Command::new(&cli_exe).args(["crash-fuzz", "--iterations", &iterations.to_string()]), "cli crash-fuzz")?;
            println!("==> All tests & sandbox verifications PASSED cleanly.");
        }
        Cmd::Dist => {
            build_dist(&root, None)?;
        }
        Cmd::Installer { version, skip_build } => {
            let ver = match version {
                Some(v) if !v.trim().is_empty() => v.trim().trim_start_matches(['v', 'V']).to_string(),
                _ => read_workspace_version(&root)?,
            };
            if !skip_build {
                build_dist(&root, Some(&ver))?;
            }
            let iss = root.join("installer").join("openwincache.iss");
            if !iss.is_file() {
                bail!("installer script not found at {}", iss.display());
            }
            let iscc = find_iscc().ok_or_else(|| {
                anyhow::anyhow!(
                    "Inno Setup compiler (ISCC.exe) was not found.\n\
                     Install Inno Setup 6 once via:\n\
                       winget install JRSoftware.InnoSetup\n\
                     (or download from https://jrsoftware.org/isinfo.php), then re-run `cargo installer`."
                )
            })?;
            println!("==> Packaging OpenWinCache {ver} Windows Setup with {}...", iscc.display());
            run_checked(
                Command::new(&iscc)
                    .current_dir(&root)
                    .arg(format!("/DAppVersion={ver}"))
                    .arg(&iss),
                "ISCC.exe",
            )?;
            let setup_exe = root
                .join("target")
                .join("installer")
                .join(format!("OpenWinCache-{ver}-x64-Setup.exe"));
            let sz = std::fs::metadata(&setup_exe).map(|m| m.len()).unwrap_or(0);
            println!(
                "==> Installer ready: {} ({:.2} MiB)",
                setup_exe.display(),
                sz as f64 / 1_048_576.0
            );
            if let Ok(hash) = sha256_file(&setup_exe) {
                let sums = root.join("target").join("installer").join("SHA256SUMS.txt");
                let line = format!("{hash}  OpenWinCache-{ver}-x64-Setup.exe\n");
                let _ = std::fs::write(&sums, &line);
                println!("    SHA-256: {hash}");
                println!("    Saved checksum to {}", sums.display());
            }
        }
    }

    Ok(())
}

fn build_dist(root: &Path, app_version: Option<&str>) -> Result<()> {
    println!("==> Building optimized release binaries...");
    let mut cmd = Command::new(cargo_exe());
    cmd.current_dir(root).args(["build", "--workspace", "--release"]);
    if let Some(v) = app_version {
        cmd.env("OPENWINCACHE_APP_VERSION", v);
    }
    run_checked(&mut cmd, "cargo build --release")?;
    for name in ["openwincache-svc", "openwincache-cli", "openwincache-ui", "openwincache-tray"] {
        let p = bin_path(root, true, name);
        let sz = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        println!("  {} ({:.2} MiB)", p.display(), sz as f64 / 1_048_576.0);
    }
    Ok(())
}

fn read_workspace_version(root: &Path) -> Result<String> {
    let raw = std::fs::read_to_string(root.join("Cargo.toml"))
        .context("failed to read workspace Cargo.toml")?;
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("version") {
            let rest = rest.trim_start();
            if let Some(val) = rest.strip_prefix('=') {
                let ver = val.trim().trim_matches('"');
                if !ver.is_empty() {
                    return Ok(ver.to_string());
                }
            }
        }
    }
    Ok("0.6.0".into())
}

fn find_iscc() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("ISCC") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    if Command::new("iscc").arg("/?").output().is_ok() {
        return Some(PathBuf::from("iscc"));
    }
    let mut candidates = vec![
        PathBuf::from(r"C:\Program Files (x86)\Inno Setup 6\ISCC.exe"),
        PathBuf::from(r"C:\Program Files\Inno Setup 6\ISCC.exe"),
    ];
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join(r"Programs\Inno Setup 6\ISCC.exe"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn sha256_file(path: &Path) -> Result<String> {
    let out = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!("(Get-FileHash -Algorithm SHA256 -LiteralPath '{}').Hash.ToLower()", path.display()),
        ])
        .output()
        .context("failed to compute SHA-256 via PowerShell")?;
    if !out.status.success() {
        bail!("Get-FileHash failed");
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}
