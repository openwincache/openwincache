#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! `openwincache-ui`: Windows 11 Fluent 2 desktop wizard & dashboard.
//! Connects over Named Pipe while open; exiting closes the window, frees all GPU resources,
//! and cleanly terminates any UI-launched virtual sandbox child process.
//!
//! In production (the default) the UI is single-instance, makes sure the `openwincache-tray`
//! icon is running, and automatically starts the `OpenWinCache` Windows Service if it is stopped
//! (e.g. after "Exit" from the tray or after it was ended from Task Manager). `--sandbox` is a
//! developer-only mode that launches/attaches to a virtual sandbox service instead.

mod elevation;
mod errors;
mod folder_picker;

use clap::Parser;
use errors::FolderTarget;
use openwincache_protocol::{
    instance, pipe, svcctl, CacheBackendKind, CacheMode, CacheRule, CacheRuleKind, DiskInfo, EnginePolicy,
    IpcRequest, IpcResponse, PartitionInfo, PrewarmPhase, PrewarmStatus, ServiceMode, SetupConfig,
    SetupState, TelemetrySnapshot, VolumeInfo, WorkloadProfile, DEFAULT_ISCSI_PORT,
    DEFAULT_PIPE_NAME, SANDBOX_PIPE_NAME,
};
use parking_lot::Mutex;
use slint::{ModelRc, SharedString, VecModel};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex as StdMutex};
use std::time::{Duration, Instant};

slint::include_modules!();

const GB_BYTES: u64 = 1024 * 1024 * 1024;
const RESERVE_GB: i32 = 16;

#[derive(Parser)]
#[command(name = "openwincache-ui", about = "OpenWinCache desktop UI")]
struct Args {
    #[arg(long)]
    sandbox: bool,
    #[arg(long)]
    pipe: Option<String>,
    #[arg(long)]
    software_renderer: bool,
    #[arg(long, hide = true)]
    dump_snapshot: Option<PathBuf>,
    #[arg(long, hide = true)]
    snapshot_step: Option<i32>,
    #[arg(long, hide = true)]
    snapshot_nav: Option<i32>,
    #[arg(long, hide = true)]
    snapshot_height: Option<u32>,
    #[arg(long, hide = true)]
    no_auto_elevate: bool,
    /// Don't launch the notification-area icon (used by dev tooling).
    #[arg(long, hide = true)]
    no_tray: bool,
}

enum UiCmd {
    Ipc(IpcRequest),
    LaunchSandbox,
}

/// Lightweight wake-up signal so background polling threads react immediately to user actions
/// without busy-looping or blocking one another.
struct Nudge {
    flag: StdMutex<bool>,
    cv: Condvar,
}

impl Nudge {
    fn new() -> Self {
        Nudge { flag: StdMutex::new(false), cv: Condvar::new() }
    }
    fn notify(&self) {
        if let Ok(mut f) = self.flag.lock() {
            *f = true;
            self.cv.notify_all();
        }
    }
    fn wait_timeout(&self, dur: Duration) {
        if let Ok(mut f) = self.flag.lock() {
            if !*f {
                let (guard, _) = self.cv.wait_timeout(f, dur).unwrap_or_else(|e| e.into_inner());
                f = guard;
            }
            *f = false;
        }
    }
}

enum PollMsg {
    Connected {
        setup: SetupState,
        telemetry: Option<TelemetrySnapshot>,
        policy: Option<(WorkloadProfile, EnginePolicy)>,
        rules: Vec<CacheRule>,
    },
    StorageSnapshot {
        disks: Option<Vec<DiskInfo>>,
        volumes: Option<Vec<VolumeInfo>>,
        partitions: Option<Vec<PartitionInfo>>,
    },
    Disconnected {
        is_error: bool,
        message: String,
    },
    ActionResult {
        is_setup: bool,
        is_policy: bool,
        silent_on_ok: bool,
        ok: bool,
        message: String,
    },
    SandboxLaunchDone {
        ok: bool,
        message: String,
    },
    /// The service is stopped and this (unelevated) user may not start it: relaunch elevated.
    NeedsElevation {
        message: String,
    },
}

fn set_status(a: &AppWindow, severity: &str, message: impl Into<String>) {
    let msg: SharedString = message.into().into();
    if a.get_status_visible()
        && a.get_status_severity().as_str() == severity
        && a.get_status_message() == msg
    {
        return;
    }
    a.set_status_severity(severity.into());
    a.set_status_message(msg);
    a.set_status_visible(true);
}

fn clear_status(a: &AppWindow) {
    a.set_status_visible(false);
    a.set_status_message("".into());
}

struct ManagedSandboxChild {
    child: Option<Child>,
    pipe_name: String,
}

impl ManagedSandboxChild {
    fn shutdown(&mut self) {
        if let Some(mut ch) = self.child.take() {
            let _ = pipe::request(&self.pipe_name, &IpcRequest::Shutdown, Duration::from_secs(2));
            let deadline = Instant::now() + Duration::from_secs(4);
            while Instant::now() < deadline {
                if let Ok(Some(_)) = ch.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = ch.kill();
            let _ = ch.wait();
        }
    }
}

impl Drop for ManagedSandboxChild {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn fmt_mib(bytes: u64) -> String {
    if bytes >= GB_BYTES {
        format!("{:.2} GiB", bytes as f64 / GB_BYTES as f64)
    } else {
        format!("{:.1} MiB", bytes as f64 / 1_048_576.0)
    }
}

fn fmt_disk_size(bytes: u64) -> String {
    let gb = bytes as f64 / GB_BYTES as f64;
    if gb >= 1000.0 {
        format!("{:.2} TB", gb / 1000.0)
    } else if gb >= 1.0 {
        format!("{:.0} GB", gb)
    } else {
        fmt_mib(bytes)
    }
}

fn fmt_uptime(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    } else if secs >= 60 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

fn bytes_to_gb_i32(bytes: u64) -> i32 {
    (bytes / GB_BYTES).min(i32::MAX as u64) as i32
}

fn max_cache_gb_for_free(free_bytes: u64) -> i32 {
    let free_gb = bytes_to_gb_i32(free_bytes);
    (free_gb - RESERVE_GB).max(0)
}

fn find_service_exe() -> PathBuf {
    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            let sibling = dir.join("openwincache-svc.exe");
            if sibling.exists() {
                return sibling;
            }
        }
    }
    PathBuf::from("openwincache-svc.exe")
}

fn sibling_exe(name: &str) -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let p = dir.join(name);
    p.exists().then_some(p)
}

/// A second launch (Start menu, desktop shortcut, tray) just raises the running window.
fn raise_existing_instance() {
    #[cfg(windows)]
    unsafe {
        // ASFW_ANY: we were just launched by the user, so we may hand foreground rights over.
        let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(u32::MAX);
    }
    instance::signal(instance::UI_SHOW_EVENT);
}

/// Starts the notification-area icon if it isn't running (it is single-instance itself).
fn ensure_tray_running() {
    if instance::instance_exists(instance::TRAY_MUTEX) {
        return;
    }
    if let Some(tray) = sibling_exe("openwincache-tray.exe") {
        if let Err(e) = Command::new(&tray).spawn() {
            eprintln!("[openwincache-ui] Failed to start {}: {e}", tray.display());
        }
    }
}

/// Restores and focuses this process's top-level window.
fn bring_to_front(a: &AppWindow) {
    let _ = a.window().show();
    a.window().set_minimized(false);
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::WindowsAndMessaging::{
            EnumThreadWindows, IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindow,
            SW_RESTORE,
        };
        unsafe extern "system" fn first_visible(hwnd: HWND, out: LPARAM) -> BOOL {
            if IsWindowVisible(hwnd).as_bool() {
                *(out.0 as *mut isize) = hwnd.0 as isize;
                return false.into();
            }
            true.into()
        }
        let mut found: isize = 0;
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(first_visible),
            LPARAM(&mut found as *mut isize as isize),
        );
        if found != 0 {
            let hwnd = HWND(found as *mut std::ffi::c_void);
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

/// Listens for the tray's / a second launch's "show" request and the tray's "exit" request.
fn spawn_instance_signal_listener(weak: slint::Weak<AppWindow>, closing: Arc<AtomicBool>) {
    let (Ok((show, _)), Ok((exit, _))) = (
        instance::NamedEvent::create(instance::UI_SHOW_EVENT),
        instance::NamedEvent::create(instance::UI_EXIT_EVENT),
    ) else {
        eprintln!("[openwincache-ui] Could not create instance events; tray integration disabled");
        return;
    };
    // Ignore stale signals from before this process started.
    show.reset();
    exit.reset();
    let _ = std::thread::Builder::new().name("owc-ui-instance".into()).spawn(move || {
        while !closing.load(Ordering::Relaxed) {
            if exit.wait(Duration::from_millis(200)) {
                // Tray "Exit OpenWinCache": close now so we don't restart the service it stops.
                closing.store(true, Ordering::SeqCst);
                let _ = slint::invoke_from_event_loop(|| {
                    let _ = slint::quit_event_loop();
                });
                break;
            }
            if show.wait(Duration::ZERO) {
                show.reset();
                let w = weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(a) = w.upgrade() {
                        bring_to_front(&a);
                    }
                });
            }
        }
    });
}

/// Keeps the production Windows Service running while the UI is open: when the pipe is
/// unreachable it checks the SCM and starts a stopped service (a few attempts, then a "Try again"
/// error), so users never have to start the service by hand — including after it was stopped
/// from the tray or ended from Task Manager.
struct ServiceSupervisor {
    is_elevated: bool,
    last_start: Option<Instant>,
    attempts: u32,
    elevation_requested: bool,
    /// When we started showing "starting/connecting" without reaching the service.
    waiting_since: Option<Instant>,
}

const MAX_START_ATTEMPTS: u32 = 3;
const START_SETTLE: Duration = Duration::from_secs(10);
/// Startup (MSiSCSI login, journal replay) normally takes seconds; give up the spinner after this.
const MAX_WAIT: Duration = Duration::from_secs(150);

impl ServiceSupervisor {
    fn new(is_elevated: bool) -> Self {
        ServiceSupervisor {
            is_elevated,
            last_start: None,
            attempts: 0,
            elevation_requested: false,
            waiting_since: None,
        }
    }

    /// "Try again" from the UI.
    fn reset(&mut self) {
        self.last_start = None;
        self.attempts = 0;
        self.elevation_requested = false;
        self.waiting_since = None;
    }

    fn on_connected(&mut self) {
        self.last_start = None;
        self.attempts = 0;
        self.waiting_since = None;
    }

    fn progress_msg(&mut self, msg: &str) -> Option<PollMsg> {
        let since = *self.waiting_since.get_or_insert_with(Instant::now);
        if since.elapsed() > MAX_WAIT {
            return Self::error(
                "OpenWinCache is taking unusually long to start. It may still be preparing your drive:                  choose Try again in a minute, or restart your PC if this keeps happening.",
            );
        }
        Some(PollMsg::Disconnected { is_error: false, message: msg.into() })
    }

    fn error(msg: &str) -> Option<PollMsg> {
        Some(PollMsg::Disconnected { is_error: true, message: msg.into() })
    }

    /// Returns a replacement status message for the disconnected view (or `None` to keep the
    /// pipe error as-is).
    fn on_disconnected(&mut self) -> Option<PollMsg> {
        use svcctl::ServiceState;
        let state = match svcctl::query(svcctl::SERVICE_NAME) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("[openwincache-ui] SCM query failed: {e}");
                return None;
            }
        };
        match state {
            ServiceState::NotInstalled => Self::error(
                "The OpenWinCache service isn't installed on this PC. Reinstall OpenWinCache to fix this.",
            ),
            ServiceState::StartPending => self.progress_msg("Starting OpenWinCache…"),
            ServiceState::StopPending => self.progress_msg("OpenWinCache is finishing a restart…"),
            ServiceState::Running | ServiceState::Other(_) => {
                self.progress_msg("Connecting to OpenWinCache…")
            }
            ServiceState::Stopped => {
                if self.last_start.is_some_and(|t| t.elapsed() < START_SETTLE) {
                    return self.progress_msg("Starting OpenWinCache…");
                }
                if self.attempts >= MAX_START_ATTEMPTS {
                    return Self::error(
                        "OpenWinCache couldn't start its background service. Try again, or restart your PC. \
                         Details are in %ProgramData%\\OpenWinCache\\logs.",
                    );
                }
                self.last_start = Some(Instant::now());
                self.attempts += 1;
                match svcctl::start(svcctl::SERVICE_NAME) {
                    Ok(()) => self.progress_msg("Starting OpenWinCache…"),
                    Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                        // Older installs don't grant users start rights on the service.
                        self.attempts = MAX_START_ATTEMPTS;
                        if !self.is_elevated && !self.elevation_requested {
                            self.elevation_requested = true;
                            Some(PollMsg::NeedsElevation {
                                message: "OpenWinCache needs administrator permission to start its service."
                                    .into(),
                            })
                        } else {
                            Self::error(
                                "OpenWinCache needs administrator permission to start its service. \
                                 Choose Try again and approve the Windows prompt.",
                            )
                        }
                    }
                    Err(e) => {
                        eprintln!("[openwincache-ui] StartService failed: {e}");
                        self.progress_msg("Starting OpenWinCache…")
                    }
                }
            }
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    if args.software_renderer {
        std::env::set_var("SLINT_BACKEND", "winit-software");
    }

    let initial_pipe = if let Some(p) = args.pipe.clone() {
        p
    } else if args.sandbox {
        SANDBOX_PIPE_NAME.to_string()
    } else {
        DEFAULT_PIPE_NAME.to_string()
    };
    // End-user mode: talk to the installed Windows Service, start it when needed, single instance.
    let manage_service =
        !args.sandbox && initial_pipe == DEFAULT_PIPE_NAME && args.dump_snapshot.is_none();

    let _instance_guard = if manage_service {
        // The elevated relaunch waits for its unelevated parent to exit and release the lock.
        let wait = if args.no_auto_elevate { Duration::from_secs(15) } else { Duration::ZERO };
        match instance::acquire_instance(instance::UI_MUTEX, wait) {
            Ok(instance::InstanceLock::Acquired(g)) => Some(g),
            Ok(instance::InstanceLock::AlreadyRunning) => {
                raise_existing_instance();
                return Ok(());
            }
            Err(e) => {
                eprintln!("[openwincache-ui] single-instance check failed: {e}");
                None
            }
        }
    } else {
        None
    };
    if manage_service && !args.no_tray {
        ensure_tray_running();
    }

    let is_elevated = elevation::is_elevated();
    let allow_auto_elevate = !args.sandbox && !args.no_auto_elevate && args.dump_snapshot.is_none();
    let mut auto_elevate_done = !allow_auto_elevate || is_elevated;
    if !auto_elevate_done && elevation::production_service_is_running(&initial_pipe) {
        auto_elevate_done = true;
        match elevation::relaunch_as_admin(0) {
            elevation::ElevateOutcome::Launched => return Ok(()),
            elevation::ElevateOutcome::Cancelled => {}
            elevation::ElevateOutcome::Failed(e) => {
                eprintln!("[openwincache-ui] Pre-launch UAC elevation failed: {e}");
            }
        }
    }

    let app = AppWindow::new()?;
    app.set_is_elevated(is_elevated);
    let weak = app.as_weak();
    let (cmd_tx, cmd_rx) = mpsc::channel::<UiCmd>();

    let active_pipe = Arc::new(Mutex::new(initial_pipe));
    let managed_sandbox = Arc::new(Mutex::new(ManagedSandboxChild {
        child: None,
        pipe_name: SANDBOX_PIPE_NAME.to_string(),
    }));
    let cached_volumes = Arc::new(Mutex::new(Vec::<VolumeInfo>::new()));
    let cached_disks = Arc::new(Mutex::new(Vec::<DiskInfo>::new()));
    let last_setup_cfg = Arc::new(Mutex::new(None::<SetupConfig>));
    let last_seen_setup_error = Arc::new(Mutex::new(None::<String>));
    let last_policy = Arc::new(Mutex::new(None::<(WorkloadProfile, EnginePolicy)>));
    let wizard_initialized = Arc::new(Mutex::new(false));
    let picker_open = Arc::new(AtomicBool::new(false));
    let elevating = Arc::new(AtomicBool::new(false));
    let auto_elevate_attempted = Arc::new(AtomicBool::new(auto_elevate_done));
    let ui_closing = Arc::new(AtomicBool::new(false));
    let is_connected_bg = Arc::new(AtomicBool::new(false));
    let service_retry = Arc::new(AtomicBool::new(false));
    if manage_service {
        spawn_instance_signal_listener(app.as_weak(), ui_closing.clone());
    }
    let telemetry_nudge = Arc::new(Nudge::new());
    let storage_nudge = Arc::new(Nudge::new());

    // Thread 1: Fast live telemetry & setup-state poller.
    // Runs strictly lightweight IPC calls so Hit Rate, Cache Used, I/O counters, and
    // Pre-warm progress update automatically every 250-500ms without ever stalling on
    // slow storage IOCTLs or mutating user actions.
    {
        let pipe_bg = active_pipe.clone();
        let weak_tel = weak.clone();
        let closing = ui_closing.clone();
        let connected_flag = is_connected_bg.clone();
        let tel_nudge = telemetry_nudge.clone();
        let st_nudge = storage_nudge.clone();
        let retry = service_retry.clone();
        std::thread::Builder::new().name("owc-ui-telemetry".into()).spawn(move || {
            let mut was_connected = false;
            let mut supervisor = ServiceSupervisor::new(is_elevated);
            loop {
                if closing.load(Ordering::Relaxed) {
                    break;
                }
                let mut msg = poll_telemetry_once(&pipe_bg);
                if retry.swap(false, Ordering::SeqCst) {
                    supervisor.reset();
                }
                if manage_service {
                    if let PollMsg::Disconnected { .. } = msg {
                        if let Some(m) = supervisor.on_disconnected() {
                            msg = m;
                        }
                    } else {
                        supervisor.on_connected();
                    }
                }
                let mut prewarm_active = false;
                if let PollMsg::Connected { ref telemetry, .. } = msg {
                    if let Some(ref t) = telemetry {
                        prewarm_active = t.prewarm.phase.is_active();
                    }
                    connected_flag.store(true, Ordering::Relaxed);
                    if !was_connected {
                        was_connected = true;
                        st_nudge.notify();
                    }
                } else {
                    connected_flag.store(false, Ordering::Relaxed);
                    was_connected = false;
                }
                let w = weak_tel.clone();
                if slint::invoke_from_event_loop(move || {
                    if let Some(a) = w.upgrade() {
                        apply_poll(&a, msg);
                    }
                })
                .is_err()
                {
                    break;
                }
                // Poll faster while pre-warming so the live progress bar & cache usage climb smoothly.
                let interval = if prewarm_active {
                    Duration::from_millis(250)
                } else {
                    Duration::from_millis(500)
                };
                tel_nudge.wait_timeout(interval);
            }
        })?;
    }

    // Thread 2: Background storage discovery (disks, volumes, partitions).
    // Isolated from telemetry so Windows storage IOCTLs never pause live metric updates.
    {
        let pipe_bg = active_pipe.clone();
        let weak_st = weak.clone();
        let closing = ui_closing.clone();
        let connected_flag = is_connected_bg.clone();
        let st_nudge = storage_nudge.clone();
        std::thread::Builder::new().name("owc-ui-storage".into()).spawn(move || {
            loop {
                if closing.load(Ordering::Relaxed) {
                    break;
                }
                if connected_flag.load(Ordering::Relaxed) {
                    let pipe_now = pipe_bg.lock().clone();
                    let msg = poll_storage_once(&pipe_now);
                    let w = weak_st.clone();
                    if slint::invoke_from_event_loop(move || {
                        if let Some(a) = w.upgrade() {
                            apply_poll(&a, msg);
                        }
                    })
                    .is_err()
                    {
                        break;
                    }
                    st_nudge.wait_timeout(Duration::from_secs(15));
                } else {
                    st_nudge.wait_timeout(Duration::from_secs(2));
                }
            }
        })?;
    }

    // Thread 3: Action executor for mutating IPC requests and sandbox launching.
    // Runs independently of telemetry polling so slow actions (Flush, Reset, Resize, Setup)
    // never freeze live metrics on the dashboard.
    {
        let pipe_bg = active_pipe.clone();
        let sb_bg = managed_sandbox.clone();
        let disks_bg = cached_disks.clone();
        let cfg_bg = last_setup_cfg.clone();
        let weak_act = weak.clone();
        let tel_nudge = telemetry_nudge.clone();
        let st_nudge = storage_nudge.clone();
        std::thread::Builder::new().name("owc-ui-actions".into()).spawn(move || {
            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    UiCmd::LaunchSandbox => {
                        let res = launch_sandbox_child(&sb_bg, &pipe_bg);
                        let (ok, message) = match res {
                            Ok(m) => (true, m),
                            Err(e) => (false, e),
                        };
                        let w = weak_act.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(a) = w.upgrade() {
                                apply_poll(&a, PollMsg::SandboxLaunchDone { ok, message });
                            }
                        });
                        tel_nudge.notify();
                        st_nudge.notify();
                    }
                    UiCmd::Ipc(req) => {
                        let is_setup = matches!(req, IpcRequest::ApplySetup(_));
                        let is_policy =
                            matches!(req, IpcRequest::SetPolicy(_) | IpcRequest::SetProfile(_));
                        let silent_on_ok = matches!(
                            req,
                            IpcRequest::TriggerPrewarm { .. } | IpcRequest::CancelPrewarm
                        );
                        let is_slow = matches!(
                            req,
                            IpcRequest::ApplySetup(_)
                                | IpcRequest::DeactivateSetup
                                | IpcRequest::DeactivateWithCleanup { .. }
                                | IpcRequest::FlushDirty
                                | IpcRequest::ResetCache
                                | IpcRequest::ResizeCache { .. }
                        );
                        let touches_storage = matches!(
                            req,
                            IpcRequest::ApplySetup(_)
                                | IpcRequest::DeactivateSetup
                                | IpcRequest::DeactivateWithCleanup { .. }
                                | IpcRequest::ResizeCache { .. }
                        );
                        let pipe_now = pipe_bg.lock().clone();
                        let timeout = if is_slow {
                            Duration::from_secs(180)
                        } else {
                            Duration::from_secs(10)
                        };
                        let allowed =
                            errors::cached_drive_letters(&disks_bg.lock(), cfg_bg.lock().as_ref());
                        let (ok, message) = match pipe::request(&pipe_now, &req, timeout) {
                            Ok(IpcResponse::Ok(s)) => (true, errors::translate_ipc_ok(&req, &s)),
                            Ok(IpcResponse::Error { code, message }) => {
                                eprintln!("[openwincache-ui] IPC error [{code}]: {message}");
                                (false, errors::translate_ipc_error(&code, &message, &allowed))
                            }
                            Ok(_) => (true, "Done.".into()),
                            Err(e) => {
                                eprintln!("[openwincache-ui] IPC transport error: {e}");
                                (false, errors::translate_transport_error(&e))
                            }
                        };
                        let w = weak_act.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(a) = w.upgrade() {
                                apply_poll(
                                    &a,
                                    PollMsg::ActionResult {
                                        is_setup,
                                        is_policy,
                                        silent_on_ok,
                                        ok,
                                        message,
                                    },
                                );
                            }
                        });
                        tel_nudge.notify();
                        if touches_storage {
                            st_nudge.notify();
                        }
                    }
                }
            }
        })?;
    }

    // Developer sandbox mode: attach to (or launch) the virtual sandbox service automatically.
    if args.sandbox && args.dump_snapshot.is_none() {
        app.set_sandbox_launching(true);
        set_status(&app, "info", "Starting the virtual sandbox…");
        let _ = cmd_tx.send(UiCmd::LaunchSandbox);
    }
    {
        let tel_nudge = telemetry_nudge.clone();
        let st_nudge = storage_nudge.clone();
        let retry = service_retry.clone();
        let w = app.as_weak();
        let tx = cmd_tx.clone();
        let sandbox = args.sandbox;
        app.on_refresh_now(move || {
            if let Some(a) = w.upgrade() {
                if !a.get_connected() && a.get_status_severity() == "critical" {
                    if sandbox && !a.get_sandbox_launching() {
                        a.set_sandbox_launching(true);
                        set_status(&a, "info", "Starting the virtual sandbox…");
                        let _ = tx.send(UiCmd::LaunchSandbox);
                    } else {
                        set_status(&a, "info", "Connecting to OpenWinCache…");
                    }
                }
            }
            retry.store(true, Ordering::SeqCst);
            tel_nudge.notify();
            st_nudge.notify();
        });
    }
    {
        let w = app.as_weak();
        app.on_select_volume(move |letter, disk_num, total_gb, free_gb, max_cache_gb| {
            if let Some(a) = w.upgrade() {
                a.set_selected_volume_letter(letter.clone());
                a.set_selected_ssd_disk_num(disk_num);
                a.set_wizard_volume_total_gb(total_gb);
                a.set_wizard_volume_free_gb(free_gb);
                a.set_wizard_max_cache_gb(max_cache_gb.max(1));
                let cur = a.get_wizard_cache_gb();
                let clamped = cur.clamp(1, max_cache_gb.max(1));
                a.set_wizard_cache_gb(clamped);
                a.set_cache_file_path(format!("{}\\OpenWinCache\\cache.owc", letter).into());
                if a.get_selected_hdd_disk() == disk_num {
                    a.set_selected_hdd_disk(-1);
                    a.set_selected_hdd_label("".into());
                }
            }
        });
    }
    {
        let w = app.as_weak();
        app.on_select_partition(move |disk_num, part_num, size_gb| {
            if let Some(a) = w.upgrade() {
                a.set_selected_part_disk(disk_num);
                a.set_selected_part_num(part_num);
                a.set_selected_ssd_disk_num(disk_num);
                a.set_wizard_cache_gb(size_gb.max(1));
                a.set_wizard_max_cache_gb(size_gb.max(1));
                if a.get_selected_hdd_disk() == disk_num {
                    a.set_selected_hdd_disk(-1);
                    a.set_selected_hdd_label("".into());
                }
            }
        });
    }
    {
        let w = app.as_weak();
        app.on_select_hdd(move |disk_num, label| {
            if let Some(a) = w.upgrade() {
                a.set_selected_hdd_disk(disk_num);
                a.set_selected_hdd_label(label);
            }
        });
    }
    {
        let w = app.as_weak();
        let vols = cached_volumes.clone();
        app.on_update_cache_file_path(move |path| {
            if let Some(a) = w.upgrade() {
                apply_cache_file_path(&a, &vols.lock(), path.as_str());
            }
        });
    }
    {
        let w = app.as_weak();
        let vols = cached_volumes.clone();
        let po = picker_open.clone();
        app.on_browse_cache_folder(move || {
            let Some(a) = w.upgrade() else { return };
            let cur = a.get_cache_file_path().to_string();
            let hint = if !cur.trim().is_empty() {
                Some(cur)
            } else {
                let letter = a.get_selected_volume_letter().to_string();
                (!letter.trim().is_empty()).then_some(letter)
            };
            let vols_cb = vols.clone();
            spawn_folder_picker(
                w.clone(),
                po.clone(),
                "Choose a folder for the cache file",
                hint,
                move |app_win, folder| {
                    let existing = app_win.get_cache_file_path().to_string();
                    let new_path = folder_picker::cache_file_path_in_folder(&folder, &existing);
                    apply_cache_file_path(app_win, &vols_cb.lock(), &new_path);
                },
            );
        });
    }
    {
        let tx = cmd_tx.clone();
        let w = app.as_weak();
        let disks = cached_disks.clone();
        app.on_apply_setup(move || {
            if let Some(a) = w.upgrade() {
                let backend = if a.get_cache_method() == 1 {
                    CacheBackendKind::DedicatedPartition {
                        disk_number: a.get_selected_part_disk().max(0) as u32,
                        partition_number: a.get_selected_part_num().max(1) as u32,
                    }
                } else {
                    CacheBackendKind::CacheFile {
                        path: a.get_cache_file_path().trim().to_string(),
                    }
                };
                let prof = match a.get_wizard_priority().as_str() {
                    "Gaming" | "GamingAndApps" => WorkloadProfile::GamingAndApps,
                    "Media" | "MediaAndVideo" => WorkloadProfile::MediaAndVideo,
                    "Custom" => WorkloadProfile::Custom,
                    _ => WorkloadProfile::Balanced,
                };
                let target_hdd_disk = a.get_selected_hdd_disk().max(0) as u32;
                let selected_disk = disks
                    .lock()
                    .iter()
                    .find(|d| d.disk_number == target_hdd_disk)
                    .cloned();
                let target_drive_letters = selected_disk
                    .as_ref()
                    .map(|d| d.drive_letters.clone())
                    .unwrap_or_default();
                let cfg = SetupConfig {
                    cache_backend: backend,
                    target_hdd_disk,
                    target_hdd_label: a.get_selected_hdd_label().to_string(),
                    target_hdd_guid: selected_disk
                        .as_ref()
                        .map(|d| d.disk_guid.clone())
                        .unwrap_or_default(),
                    target_hdd_serial: selected_disk
                        .as_ref()
                        .map(|d| d.serial_number.clone())
                        .unwrap_or_default(),
                    target_hdd_model: selected_disk
                        .as_ref()
                        .map(|d| d.model.clone())
                        .unwrap_or_default(),
                    target_hdd_size_bytes: selected_disk
                        .as_ref()
                        .map(|d| d.size_bytes)
                        .unwrap_or(0),
                    target_drive_letters,
                    cache_size_gb: a.get_wizard_cache_gb().max(1) as u32,
                    cache_mode: if a.get_wizard_write_back() {
                        CacheMode::WriteBack
                    } else {
                        CacheMode::WriteThrough
                    },
                    profile: prof,
                    policy: EnginePolicy::for_profile(prof),
                    rules: Vec::new(),
                    attach_msiscsi: true,
                    iscsi_port: DEFAULT_ISCSI_PORT,
                };
                a.set_wizard_busy(true);
                a.set_wizard_error("".into());
                let _ = tx.send(UiCmd::Ipc(IpcRequest::ApplySetup(cfg)));
            }
        });
    }
    {
        let st_nudge = storage_nudge.clone();
        let w = app.as_weak();
        let last_cfg = last_setup_cfg.clone();
        let vols = cached_volumes.clone();
        app.on_open_wizard(move || {
            st_nudge.notify();
            if let Some(a) = w.upgrade() {
                if let Some(cfg) = last_cfg.lock().clone() {
                    prefill_wizard_from_config(&a, &cfg, &vols.lock());
                    a.set_wizard_can_cancel(true);
                } else {
                    a.set_wizard_can_cancel(false);
                }
                a.set_wizard_step(0);
                a.set_wizard_error("".into());
                a.set_show_wizard(true);
            }
        });
    }
    {
        let w = app.as_weak();
        app.on_cancel_wizard(move || {
            if let Some(a) = w.upgrade() {
                a.set_show_wizard(false);
                a.set_wizard_error("".into());
            }
        });
    }
    {
        let tx = cmd_tx.clone();
        let w = app.as_weak();
        let wiz_init = wizard_initialized.clone();
        app.on_deactivate_setup(move |delete_cache_file| {
            *wiz_init.lock() = false;
            if let Some(a) = w.upgrade() {
                set_status(&a, "info", "Flushing pending writes and stopping caching…");
            }
            let _ = tx.send(UiCmd::Ipc(IpcRequest::DeactivateWithCleanup {
                delete_cache_file,
            }));
        });
    }
    {
        let tx = cmd_tx.clone();
        let w = app.as_weak();
        app.on_flush_dirty(move || {
            if let Some(a) = w.upgrade() {
                set_status(&a, "info", "Flushing pending writes to the hard drive…");
            }
            let _ = tx.send(UiCmd::Ipc(IpcRequest::FlushDirty));
        });
    }
    {
        let tx = cmd_tx.clone();
        let w = app.as_weak();
        app.on_reset_cache(move || {
            if let Some(a) = w.upgrade() {
                set_status(&a, "info", "Clearing cache…");
            }
            let _ = tx.send(UiCmd::Ipc(IpcRequest::ResetCache));
        });
    }
    {
        let tx = cmd_tx.clone();
        let w = app.as_weak();
        app.on_select_profile(move |p| {
            let prof = match p.as_str() {
                "Gaming" => WorkloadProfile::GamingAndApps,
                "Media" => WorkloadProfile::MediaAndVideo,
                _ => WorkloadProfile::Balanced,
            };
            if let Some(a) = w.upgrade() {
                a.set_policy_dirty(false);
            }
            let _ = tx.send(UiCmd::Ipc(IpcRequest::SetProfile(prof)));
        });
    }
    {
        let tx = cmd_tx.clone();
        let weak_pol = app.as_weak();
        let lp = last_policy.clone();
        app.on_apply_policy(move || {
            if let Some(a) = weak_pol.upgrade() {
                let mut pol = lp
                    .lock()
                    .as_ref()
                    .map(|(_, p)| p.clone())
                    .unwrap_or_default();
                pol.sequential_bypass = a.get_seq_bypass();
                pol.sequential_threshold_kb = a.get_seq_threshold_kb().max(64) as u32;
                pol.decay_interval_gb = a.get_decay_gb().max(1) as u64;
                pol.readahead_blocks = a.get_readahead_blocks().max(0) as u32;
                pol.probation_ratio_pct = a.get_probation_pct().clamp(1, 90) as u8;
                pol.write_to_read_promotion = a.get_write_to_read();
                let _ = tx.send(UiCmd::Ipc(IpcRequest::SetPolicy(pol)));
            }
        });
    }
    {
        let weak_disc = app.as_weak();
        let lp = last_policy.clone();
        app.on_discard_policy(move || {
            if let Some(a) = weak_disc.upgrade() {
                if let Some((profile, pol)) = lp.lock().clone() {
                    sync_policy_to_ui(&a, profile, &pol);
                }
                a.set_policy_dirty(false);
            }
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_set_cache_mode(move |wb| {
            let _ = tx.send(UiCmd::Ipc(IpcRequest::SetCacheMode(if wb {
                CacheMode::WriteBack
            } else {
                CacheMode::WriteThrough
            })));
        });
    }
    {
        let tx = cmd_tx.clone();
        let w = app.as_weak();
        let disks = cached_disks.clone();
        let last_cfg = last_setup_cfg.clone();
        app.on_add_rule(move |kind, val| {
            let val = val.trim().to_string();
            if val.is_empty() {
                return;
            }
            let rk = match kind.as_str() {
                "ext" => CacheRuleKind::ExcludeExtension(val),
                "pin" | "excl" => {
                    let allowed =
                        errors::cached_drive_letters(&disks.lock(), last_cfg.lock().as_ref());
                    match errors::validate_folder_for_cached_drive(
                        &val,
                        &allowed,
                        FolderTarget::Rule,
                    ) {
                        Ok(valid) => {
                            if kind.as_str() == "pin" {
                                CacheRuleKind::PinFolder(valid)
                            } else {
                                CacheRuleKind::ExcludeFolder(valid)
                            }
                        }
                        Err(msg) => {
                            if let Some(a) = w.upgrade() {
                                set_status(&a, "critical", msg);
                            }
                            return;
                        }
                    }
                }
                _ => CacheRuleKind::ExcludeFolder(val),
            };
            if let Some(a) = w.upgrade() {
                a.set_rule_input_text("".into());
            }
            let _ = tx.send(UiCmd::Ipc(IpcRequest::AddRule(rk)));
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_remove_rule(move |id| {
            let _ = tx.send(UiCmd::Ipc(IpcRequest::RemoveRule(id as u64)));
        });
    }
    {
        let tx = cmd_tx.clone();
        let w = app.as_weak();
        let disks = cached_disks.clone();
        let last_cfg = last_setup_cfg.clone();
        app.on_prewarm_folder(move |folder| {
            let f = folder.trim().to_string();
            if f.is_empty() {
                return;
            }
            let allowed = errors::cached_drive_letters(&disks.lock(), last_cfg.lock().as_ref());
            match errors::validate_folder_for_cached_drive(&f, &allowed, FolderTarget::Prewarm) {
                Ok(valid) => {
                    if let Some(a) = w.upgrade() {
                        a.set_prewarm_cancelling(false);
                        if a.get_status_severity() == "critical" {
                            clear_status(&a);
                        }
                    }
                    let _ = tx.send(UiCmd::Ipc(IpcRequest::TriggerPrewarm { folder: valid }));
                }
                Err(msg) => {
                    if let Some(a) = w.upgrade() {
                        set_status(&a, "critical", msg);
                    }
                }
            }
        });
    }
    {
        let pipe_cancel = active_pipe.clone();
        let tel_nudge = telemetry_nudge.clone();
        let w = app.as_weak();
        app.on_cancel_prewarm(move || {
            if let Some(a) = w.upgrade() {
                a.set_prewarm_cancelling(true);
            }
            // Dispatch CancelPrewarm on a dedicated one-shot thread so it never waits
            // behind any other IPC command.
            let pipe_now = pipe_cancel.lock().clone();
            let nudge = tel_nudge.clone();
            let _ = std::thread::Builder::new().name("owc-prewarm-cancel".into()).spawn(move || {
                let _ = pipe::request(&pipe_now, &IpcRequest::CancelPrewarm, Duration::from_secs(5));
                nudge.notify();
            });
        });
    }
    {
        let w = app.as_weak();
        let disks = cached_disks.clone();
        let last_cfg = last_setup_cfg.clone();
        let po = picker_open.clone();
        app.on_browse_rule_folder(move |kind, cur| {
            let title = if kind.as_str() == "pin" {
                "Choose a folder to always cache"
            } else {
                "Choose a folder to exclude"
            };
            let cur_s = cur.trim().to_string();
            let hint = if !cur_s.is_empty() {
                Some(cur_s)
            } else {
                active_hdd_initial_dir(&disks.lock(), last_cfg.lock().as_ref())
            };
            let disks_cb = disks.clone();
            let cfg_cb = last_cfg.clone();
            spawn_folder_picker(w.clone(), po.clone(), title, hint, move |app_win, folder| {
                let allowed =
                    errors::cached_drive_letters(&disks_cb.lock(), cfg_cb.lock().as_ref());
                match errors::validate_folder_for_cached_drive(
                    &folder,
                    &allowed,
                    FolderTarget::Rule,
                ) {
                    Ok(valid) => {
                        app_win.set_rule_input_text(valid.into());
                        if app_win.get_status_severity() == "critical" {
                            clear_status(app_win);
                        }
                    }
                    Err(msg) => {
                        set_status(app_win, "critical", msg);
                    }
                }
            });
        });
    }
    {
        let w = app.as_weak();
        let disks = cached_disks.clone();
        let last_cfg = last_setup_cfg.clone();
        let po = picker_open.clone();
        app.on_browse_prewarm_folder(move |cur| {
            let cur_s = cur.trim().to_string();
            let hint = if !cur_s.is_empty() {
                Some(cur_s)
            } else {
                active_hdd_initial_dir(&disks.lock(), last_cfg.lock().as_ref())
            };
            let disks_cb = disks.clone();
            let cfg_cb = last_cfg.clone();
            spawn_folder_picker(
                w.clone(),
                po.clone(),
                "Choose a folder to pre-warm",
                hint,
                move |app_win, folder| {
                    let allowed =
                        errors::cached_drive_letters(&disks_cb.lock(), cfg_cb.lock().as_ref());
                    match errors::validate_folder_for_cached_drive(
                        &folder,
                        &allowed,
                        FolderTarget::Prewarm,
                    ) {
                        Ok(valid) => {
                            app_win.set_prewarm_folder_path(valid.into());
                            if app_win.get_status_severity() == "critical" {
                                clear_status(app_win);
                            }
                        }
                        Err(msg) => {
                            set_status(app_win, "critical", msg);
                        }
                    }
                },
            );
        });
    }
    {
        let tx = cmd_tx.clone();
        let w = app.as_weak();
        app.on_apply_resize_gb(move |gb| {
            if let Some(a) = w.upgrade() {
                set_status(&a, "info", format!("Resizing cache to {} GB…", gb.max(1)));
            }
            let _ = tx.send(UiCmd::Ipc(IpcRequest::ResizeCache {
                new_size_bytes: gb.max(1) as u64 * GB_BYTES,
            }));
        });
    }
    {
        let w = app.as_weak();
        let elev = elevating.clone();
        app.on_restart_as_admin(move || {
            spawn_relaunch_as_admin(w.clone(), elev.clone());
        });
    }

    // Intercept poll results to update Rust-side caches too
    // (we pass cached_volumes/last_setup_cfg/wizard_initialized via global/static or clean helper)
    // Wait: apply_poll runs on the UI thread; let's attach a small callback/sync via Arcs using a thread-local!
    UI_SHARED.with(|cell| {
        *cell.borrow_mut() = Some(UiSharedState {
            cached_volumes,
            cached_disks,
            last_setup_cfg,
            last_seen_setup_error,
            last_policy,
            wizard_initialized,
            is_elevated,
            elevating,
            auto_elevate_attempted,
        });
    });

    if let Some(snap_path) = args.dump_snapshot.clone() {
        if let Some(h) = args.snapshot_height {
            app.window().set_size(slint::LogicalSize::new(1100.0, h as f32));
        }
        let w1 = app.as_weak();
        let step_opt = args.snapshot_step;
        let nav_opt = args.snapshot_nav;
        slint::Timer::single_shot(Duration::from_millis(1000), move || {
            if let Some(a) = w1.upgrade() {
                if let Some(st) = step_opt {
                    a.set_show_wizard(true);
                    a.set_wizard_step(st);
                }
                if let Some(nv) = nav_opt {
                    a.set_show_wizard(false);
                    a.set_active_nav(nv);
                }
                let w2 = a.as_weak();
                let sp = snap_path.clone();
                slint::Timer::single_shot(Duration::from_millis(250), move || {
                    if let Some(a2) = w2.upgrade() {
                        if let Ok(buf) = a2.window().take_snapshot() {
                            let _ = write_rgba_bmp(&sp, &buf);
                        }
                    }
                    let _ = slint::quit_event_loop();
                });
            }
        });
    }

    app.run()?;

    // Wake and stop background worker threads cleanly, and shut down any UI-launched sandbox child.
    ui_closing.store(true, Ordering::SeqCst);
    telemetry_nudge.notify();
    storage_nudge.notify();
    managed_sandbox.lock().shutdown();
    Ok(())
}

fn write_rgba_bmp(
    path: &std::path::Path,
    buf: &slint::SharedPixelBuffer<slint::Rgba8Pixel>,
) -> std::io::Result<()> {
    let w = buf.width();
    let h = buf.height();
    let pixel_bytes = (w as usize) * (h as usize) * 4;
    let file_size = 54 + pixel_bytes;
    let mut out = Vec::with_capacity(file_size);
    // BITMAPFILEHEADER (14 bytes)
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    // BITMAPINFOHEADER (40 bytes, negative height = top-down)
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(-(h as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    for p in buf.as_slice() {
        out.extend_from_slice(&[p.b, p.g, p.r, p.a]);
    }
    std::fs::write(path, out)
}

struct UiSharedState {
    cached_volumes: Arc<Mutex<Vec<VolumeInfo>>>,
    cached_disks: Arc<Mutex<Vec<DiskInfo>>>,
    last_setup_cfg: Arc<Mutex<Option<SetupConfig>>>,
    last_seen_setup_error: Arc<Mutex<Option<String>>>,
    last_policy: Arc<Mutex<Option<(WorkloadProfile, EnginePolicy)>>>,
    wizard_initialized: Arc<Mutex<bool>>,
    is_elevated: bool,
    elevating: Arc<AtomicBool>,
    auto_elevate_attempted: Arc<AtomicBool>,
}

fn spawn_relaunch_as_admin(weak: slint::Weak<AppWindow>, elevating: Arc<AtomicBool>) {
    if elevating.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }
    if let Some(a) = weak.upgrade() {
        a.set_elevating(true);
    }
    let owner_hwnd = folder_picker::current_owner_hwnd();
    let elev_bg = elevating.clone();
    let weak_bg = weak.clone();
    let spawn_res = std::thread::Builder::new().name("owc-elevate".into()).spawn(move || {
        let outcome = elevation::relaunch_as_admin(owner_hwnd);
        elev_bg.store(false, Ordering::SeqCst);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(a) = weak_bg.upgrade() {
                a.set_elevating(false);
                match outcome {
                    elevation::ElevateOutcome::Launched => {
                        let _ = slint::quit_event_loop();
                    }
                    elevation::ElevateOutcome::Cancelled => {}
                    elevation::ElevateOutcome::Failed(e) => {
                        eprintln!("[openwincache-ui] UAC elevation failed: {e}");
                        set_status(&a, "critical", errors::friendly_elevation_error());
                    }
                }
            }
        });
    });
    if let Err(e) = spawn_res {
        elevating.store(false, Ordering::SeqCst);
        eprintln!("[openwincache-ui] Failed to spawn elevation thread: {e}");
        if let Some(a) = weak.upgrade() {
            a.set_elevating(false);
            set_status(&a, "critical", errors::friendly_elevation_error());
        }
    }
}

fn apply_cache_file_path(a: &AppWindow, volumes: &[VolumeInfo], path: &str) {
    a.set_cache_file_path(path.into());
    let p = path.trim();
    if p.len() >= 2 && p.as_bytes()[1] == b':' {
        let letter = format!("{}:", p.chars().next().unwrap().to_ascii_uppercase());
        if let Some(v) = volumes.iter().find(|v| v.drive_letter == letter) {
            let disk_num = v.disk_number.map_or(-1, |n| n as i32);
            let max_gb = max_cache_gb_for_free(v.free_bytes).max(1);
            a.set_selected_volume_letter(v.drive_letter.clone().into());
            a.set_selected_ssd_disk_num(disk_num);
            a.set_wizard_volume_total_gb(bytes_to_gb_i32(v.total_bytes));
            a.set_wizard_volume_free_gb(bytes_to_gb_i32(v.free_bytes));
            a.set_wizard_max_cache_gb(max_gb);
            let cur = a.get_wizard_cache_gb();
            a.set_wizard_cache_gb(cur.clamp(1, max_gb));
            if disk_num >= 0 && a.get_selected_hdd_disk() == disk_num {
                a.set_selected_hdd_disk(-1);
                a.set_selected_hdd_label("".into());
            }
        }
    }
}

fn active_hdd_initial_dir(disks: &[DiskInfo], cfg: Option<&SetupConfig>) -> Option<String> {
    errors::cached_drive_letters(disks, cfg).into_iter().next()
}

fn spawn_folder_picker<F>(
    weak: slint::Weak<AppWindow>,
    picker_open: Arc<AtomicBool>,
    title: &'static str,
    initial_hint: Option<String>,
    on_selected: F,
) where
    F: FnOnce(&AppWindow, String) + Send + 'static,
{
    if picker_open.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }
    if let Some(a) = weak.upgrade() {
        a.set_folder_picker_open(true);
    }
    let owner_hwnd = folder_picker::current_owner_hwnd();
    let po_bg = picker_open.clone();
    let weak_bg = weak.clone();
    let spawn_res = std::thread::Builder::new().name("owc-folder-picker".into()).spawn(move || {
        let result = folder_picker::pick_folder(owner_hwnd, title, initial_hint.as_deref());
        po_bg.store(false, Ordering::SeqCst);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(a) = weak_bg.upgrade() {
                a.set_folder_picker_open(false);
                match result {
                    Ok(Some(folder)) => on_selected(&a, folder),
                    Ok(None) => {}
                    Err(e) => {
                        eprintln!("[openwincache-ui] Folder picker error: {e}");
                        set_status(&a, "critical", errors::friendly_folder_picker_error());
                    }
                }
            }
        });
    });
    if let Err(e) = spawn_res {
        picker_open.store(false, Ordering::SeqCst);
        eprintln!("[openwincache-ui] Failed to spawn folder picker thread: {e}");
        if let Some(a) = weak.upgrade() {
            a.set_folder_picker_open(false);
            set_status(&a, "critical", errors::friendly_folder_picker_error());
        }
    }
}

fn sync_policy_to_ui(a: &AppWindow, profile: WorkloadProfile, pol: &EnginePolicy) {
    a.set_active_profile(format!("{profile:?}").into());
    a.set_seq_bypass(pol.sequential_bypass);
    a.set_seq_threshold_kb(pol.sequential_threshold_kb as i32);
    a.set_readahead_blocks(pol.readahead_blocks as i32);
    a.set_probation_pct(pol.probation_ratio_pct as i32);
    a.set_write_to_read(pol.write_to_read_promotion);
    a.set_decay_gb(pol.decay_interval_gb as i32);
}

thread_local! {
    static UI_SHARED: std::cell::RefCell<Option<UiSharedState>> = const { std::cell::RefCell::new(None) };
}

fn launch_sandbox_child(
    sb_guard: &Arc<Mutex<ManagedSandboxChild>>,
    active_pipe: &Arc<Mutex<String>>,
) -> Result<String, String> {
    {
        let mut g = sb_guard.lock();
        g.shutdown();
    }
    // Check if sandbox pipe is already alive
    if matches!(
        pipe::request(SANDBOX_PIPE_NAME, &IpcRequest::Ping, Duration::from_millis(300)),
        Ok(IpcResponse::Pong)
    ) {
        *active_pipe.lock() = SANDBOX_PIPE_NAME.to_string();
        return Ok("Connected to the running virtual sandbox.".into());
    }

    let svc = find_service_exe();
    let child = Command::new(&svc)
        .args([
            "--sandbox",
            "--await-setup",
            "--port",
            "13260",
            "--pipe",
            SANDBOX_PIPE_NAME,
        ])
        .spawn()
        .map_err(|e| {
            eprintln!("[openwincache-ui] Failed to launch {}: {e}", svc.display());
            errors::friendly_sandbox_launch_error(false)
        })?;

    {
        let mut g = sb_guard.lock();
        g.child = Some(child);
        g.pipe_name = SANDBOX_PIPE_NAME.to_string();
    }

    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if matches!(
            pipe::request(SANDBOX_PIPE_NAME, &IpcRequest::Ping, Duration::from_millis(400)),
            Ok(IpcResponse::Pong)
        ) {
            *active_pipe.lock() = SANDBOX_PIPE_NAME.to_string();
            return Ok("Virtual sandbox started (no real drives are touched).".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(errors::friendly_sandbox_launch_error(true))
}

fn disconnected_poll_msg(res: std::io::Result<IpcResponse>) -> PollMsg {
    match res {
        Ok(IpcResponse::Error { code, message }) => {
            eprintln!("[openwincache-ui] Service poll error [{code}]: {message}");
            PollMsg::Disconnected {
                is_error: true,
                message: errors::translate_ipc_error(&code, &message, &[]),
            }
        }
        Err(e) => {
            let (is_error, message) = errors::translate_disconnect_error(&e);
            PollMsg::Disconnected { is_error, message }
        }
        _ => PollMsg::Disconnected {
            is_error: true,
            message: "Received an unexpected response from the OpenWinCache service. Try reconnecting."
                .into(),
        },
    }
}

fn poll_telemetry_once(active_pipe: &Arc<Mutex<String>>) -> PollMsg {
    let pipe_name = active_pipe.lock().clone();
    let setup = match pipe::request(&pipe_name, &IpcRequest::GetSetupState, Duration::from_secs(2))
    {
        Ok(IpcResponse::SetupState(s)) => s,
        other => return disconnected_poll_msg(other),
    };

    let (telemetry, policy, rules) = if setup.running {
        let t = match pipe::request(&pipe_name, &IpcRequest::GetTelemetry, Duration::from_secs(2))
        {
            Ok(IpcResponse::Telemetry(t)) => Some(t),
            _ => None,
        };
        let pol = match pipe::request(&pipe_name, &IpcRequest::GetPolicy, Duration::from_secs(2)) {
            Ok(IpcResponse::Policy { profile, policy }) => Some((profile, policy)),
            _ => None,
        };
        let r = match pipe::request(&pipe_name, &IpcRequest::ListRules, Duration::from_secs(2)) {
            Ok(IpcResponse::Rules(r)) => r,
            _ => vec![],
        };
        (t, pol, r)
    } else {
        (None, None, vec![])
    };

    PollMsg::Connected { setup, telemetry, policy, rules }
}

fn poll_storage_once(pipe_name: &str) -> PollMsg {
    let disks = match pipe::request(pipe_name, &IpcRequest::ListDisks, Duration::from_secs(3)) {
        Ok(IpcResponse::Disks(d)) => Some(d),
        _ => None,
    };
    let volumes = match pipe::request(pipe_name, &IpcRequest::ListVolumes, Duration::from_secs(3)) {
        Ok(IpcResponse::Volumes(v)) => Some(v),
        _ => None,
    };
    let partitions =
        match pipe::request(pipe_name, &IpcRequest::ListPartitions, Duration::from_secs(3)) {
            Ok(IpcResponse::Partitions(p)) => Some(p),
            _ => None,
        };
    PollMsg::StorageSnapshot { disks, volumes, partitions }
}

fn sync_prewarm_to_ui(a: &AppWindow, p: &PrewarmStatus) {
    let active = p.phase.is_active();
    a.set_prewarm_active(active);
    if !active {
        a.set_prewarm_cancelling(false);
    }
    match p.phase {
        PrewarmPhase::Idle => {
            a.set_prewarm_phase("idle".into());
            a.set_prewarm_progress(0.0);
            a.set_prewarm_title("".into());
            a.set_prewarm_detail("".into());
            a.set_prewarm_badge("".into());
            a.set_prewarm_badge_kind("neutral".into());
        }
        PrewarmPhase::Scanning => {
            a.set_prewarm_phase("scanning".into());
            a.set_prewarm_progress(0.0);
            a.set_prewarm_title(format!("Scanning \"{}\"", p.folder).into());
            a.set_prewarm_badge("Scanning".into());
            a.set_prewarm_badge_kind("accent".into());
            let detail = if p.files_scanned > 0 {
                format!(
                    "{} files inspected — ranking highest-impact files for available cache capacity…",
                    p.files_scanned
                )
            } else {
                "Inspecting folder contents and applying cache rules…".into()
            };
            a.set_prewarm_detail(detail.into());
        }
        PrewarmPhase::Warming => {
            let ratio = if p.total_bytes == 0 {
                1.0
            } else {
                (p.warmed_bytes as f32 / p.total_bytes as f32).clamp(0.0, 1.0)
            };
            let pct = (ratio * 100.0).round() as u32;
            a.set_prewarm_phase("warming".into());
            a.set_prewarm_progress(ratio);
            a.set_prewarm_title(format!("Pre-warming \"{}\"", p.folder).into());
            a.set_prewarm_badge(format!("{pct}%").into());
            a.set_prewarm_badge_kind("accent".into());
            let mut detail = format!(
                "{} / {} warmed  ·  {} files selected",
                fmt_mib(p.warmed_bytes),
                fmt_mib(p.total_bytes),
                p.files_selected
            );
            if p.replaced_bytes > 0 {
                detail.push_str(&format!(
                    "  ·  {} cold cache replaced",
                    fmt_mib(p.replaced_bytes)
                ));
            }
            if p.capped_by_capacity && p.files_skipped > 0 {
                detail.push_str(&format!(
                    "  ·  {} skipped to protect hot/pinned data",
                    p.files_skipped
                ));
            } else if p.already_cached_bytes > 0 {
                detail.push_str(&format!(
                    "  ·  {} already cached",
                    fmt_mib(p.already_cached_bytes)
                ));
            }
            a.set_prewarm_detail(detail.into());
        }
        PrewarmPhase::Completed => {
            a.set_prewarm_phase("completed".into());
            a.set_prewarm_progress(1.0);
            a.set_prewarm_title(format!("Finished pre-warming \"{}\"", p.folder).into());
            if p.capped_by_capacity {
                a.set_prewarm_badge("Smart-capped".into());
                a.set_prewarm_badge_kind("caution".into());
            } else {
                a.set_prewarm_badge("Completed".into());
                a.set_prewarm_badge_kind("success".into());
            }
            let detail = if p.warmed_bytes == 0 && p.already_cached_bytes > 0 {
                format!(
                    "All eligible files ({}) were already in the SSD cache. No disk reads were needed.",
                    fmt_mib(p.already_cached_bytes)
                )
            } else if p.warmed_bytes == 0 {
                "No eligible files needed pre-warming (folder is empty or excluded by rules).".into()
            } else {
                let mut parts = Vec::new();
                if p.replaced_bytes > 0 {
                    parts.push(format!("replaced {} of older cold cache", fmt_mib(p.replaced_bytes)));
                }
                if p.already_cached_bytes > 0 {
                    parts.push(format!("{} already cached", fmt_mib(p.already_cached_bytes)));
                }
                if p.capped_by_capacity && p.files_skipped > 0 {
                    parts.push(format!(
                        "{} larger or lower-priority files skipped to protect hot/pinned cache",
                        p.files_skipped
                    ));
                }
                if parts.is_empty() {
                    format!(
                        "Warmed {} across {} files into your SSD cache.",
                        fmt_mib(p.warmed_bytes),
                        p.files_selected
                    )
                } else {
                    format!(
                        "Warmed {} across {} files ({}).",
                        fmt_mib(p.warmed_bytes),
                        p.files_selected,
                        parts.join("; ")
                    )
                }
            };
            a.set_prewarm_detail(detail.into());
        }
        PrewarmPhase::Cancelled => {
            let ratio = if p.total_bytes > 0 {
                (p.warmed_bytes as f32 / p.total_bytes as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            a.set_prewarm_phase("cancelled".into());
            a.set_prewarm_progress(ratio);
            a.set_prewarm_title(format!("Pre-warm cancelled for \"{}\"", p.folder).into());
            a.set_prewarm_badge("Cancelled".into());
            a.set_prewarm_badge_kind("caution".into());
            let detail = if p.warmed_bytes > 0 {
                format!(
                    "{} was warmed before cancelling and remains in your SSD cache.",
                    fmt_mib(p.warmed_bytes)
                )
            } else {
                "Stopped before any new data was cached.".into()
            };
            a.set_prewarm_detail(detail.into());
        }
        PrewarmPhase::CacheFull => {
            a.set_prewarm_phase("cache_full".into());
            a.set_prewarm_progress(0.0);
            a.set_prewarm_title("Cache is full of protected data".into());
            a.set_prewarm_badge("Protected".into());
            a.set_prewarm_badge_kind("caution".into());
            a.set_prewarm_detail(
                "All cache space is currently held by pinned folders or actively hot files, so nothing was evicted. Clear the cache or increase its size in Storage to make room."
                    .into(),
            );
        }
        PrewarmPhase::Failed => {
            a.set_prewarm_phase("failed".into());
            a.set_prewarm_progress(0.0);
            a.set_prewarm_title(format!("Pre-warm failed for \"{}\"", p.folder).into());
            a.set_prewarm_badge("Failed".into());
            a.set_prewarm_badge_kind("critical".into());
            a.set_prewarm_detail(
                p.error
                    .clone()
                    .unwrap_or_else(|| "An I/O error occurred while reading the folder.".into())
                    .into(),
            );
        }
    }
}

fn init_wizard_defaults(
    a: &AppWindow,
    disks: &[DiskInfo],
    volumes: &[VolumeInfo],
    partitions: &[PartitionInfo],
) {
    // Pick best volume for Cache File: non-system SSD with most free space, else any SSD with >=1GB free, else largest volume
    let best_vol = volumes
        .iter()
        .filter(|v| v.is_ssd && !v.is_system && max_cache_gb_for_free(v.free_bytes) >= 1)
        .max_by_key(|v| v.free_bytes)
        .or_else(|| {
            volumes
                .iter()
                .filter(|v| v.is_ssd && max_cache_gb_for_free(v.free_bytes) >= 1)
                .max_by_key(|v| v.free_bytes)
        })
        .or_else(|| {
            volumes
                .iter()
                .filter(|v| max_cache_gb_for_free(v.free_bytes) >= 1)
                .max_by_key(|v| v.free_bytes)
        });

    let mut ssd_disk_num = -1;
    if let Some(v) = best_vol {
        let max_gb = max_cache_gb_for_free(v.free_bytes).max(1);
        ssd_disk_num = v.disk_number.map_or(-1, |n| n as i32);
        a.set_selected_volume_letter(v.drive_letter.clone().into());
        a.set_selected_ssd_disk_num(ssd_disk_num);
        a.set_cache_file_path(format!("{}\\OpenWinCache\\cache.owc", v.drive_letter).into());
        a.set_wizard_volume_total_gb(bytes_to_gb_i32(v.total_bytes));
        a.set_wizard_volume_free_gb(bytes_to_gb_i32(v.free_bytes));
        a.set_wizard_max_cache_gb(max_gb);
        a.set_wizard_cache_gb(64.min(max_gb).max(1));
    }

    if let Some(p) = partitions.iter().find(|p| p.is_opencache_gpt && !p.is_system_disk) {
        a.set_selected_part_disk(p.disk_number as i32);
        a.set_selected_part_num(p.partition_number as i32);
    }

    // Pick first eligible secondary HDD
    let best_hdd = disks
        .iter()
        .find(|d| !d.is_system_or_boot && !d.is_ssd && d.disk_number as i32 != ssd_disk_num)
        .or_else(|| {
            disks
                .iter()
                .find(|d| !d.is_system_or_boot && d.disk_number as i32 != ssd_disk_num)
        });
    if let Some(h) = best_hdd {
        let letters = h.drive_letters.join(", ");
        let lbl = if letters.is_empty() {
            format!("Disk {} — {}", h.disk_number, h.model)
        } else {
            format!("Disk {} — {} ({})", h.disk_number, h.model, letters)
        };
        a.set_selected_hdd_disk(h.disk_number as i32);
        a.set_selected_hdd_label(lbl.into());
    }

    a.set_cache_method(0);
    a.set_wizard_priority("Balanced".into());
    a.set_wizard_write_back(false);
    a.set_wizard_step(0);
    a.set_wizard_can_cancel(false);
}

fn prefill_wizard_from_config(a: &AppWindow, cfg: &SetupConfig, volumes: &[VolumeInfo]) {
    match &cfg.cache_backend {
        CacheBackendKind::CacheFile { path } => {
            a.set_cache_method(0);
            a.set_cache_file_path(path.clone().into());
            if path.len() >= 2 && path.as_bytes()[1] == b':' {
                let letter = format!("{}:", path.chars().next().unwrap().to_ascii_uppercase());
                if let Some(v) = volumes.iter().find(|v| v.drive_letter == letter) {
                    let max_gb = max_cache_gb_for_free(v.free_bytes).max(cfg.cache_size_gb as i32);
                    a.set_selected_volume_letter(v.drive_letter.clone().into());
                    a.set_selected_ssd_disk_num(v.disk_number.map_or(-1, |n| n as i32));
                    a.set_wizard_volume_total_gb(bytes_to_gb_i32(v.total_bytes));
                    a.set_wizard_volume_free_gb(bytes_to_gb_i32(v.free_bytes));
                    a.set_wizard_max_cache_gb(max_gb.max(1));
                }
            }
        }
        CacheBackendKind::DedicatedPartition { disk_number, partition_number } => {
            a.set_cache_method(1);
            a.set_selected_part_disk(*disk_number as i32);
            a.set_selected_part_num(*partition_number as i32);
            a.set_selected_ssd_disk_num(*disk_number as i32);
        }
        _ => {
            a.set_cache_method(0);
        }
    }
    a.set_selected_hdd_disk(cfg.target_hdd_disk as i32);
    a.set_selected_hdd_label(cfg.target_hdd_label.clone().into());
    a.set_wizard_cache_gb((cfg.cache_size_gb as i32).max(1));
    a.set_wizard_write_back(cfg.cache_mode == CacheMode::WriteBack);
    let prio = match cfg.profile {
        WorkloadProfile::GamingAndApps => "Gaming",
        WorkloadProfile::MediaAndVideo => "Media",
        WorkloadProfile::Custom => "Custom",
        WorkloadProfile::Balanced => "Balanced",
    };
    a.set_wizard_priority(prio.into());
}

fn apply_poll(a: &AppWindow, msg: PollMsg) {
    match msg {
        PollMsg::NeedsElevation { message } => {
            a.set_connected(false);
            a.set_mode_badge("Disconnected".into());
            set_status(a, "critical", message);
            let elev = UI_SHARED.with(|cell| {
                cell.borrow().as_ref().filter(|s| !s.is_elevated).map(|s| s.elevating.clone())
            });
            if let Some(elev) = elev {
                spawn_relaunch_as_admin(a.as_weak(), elev);
            }
        }
        PollMsg::SandboxLaunchDone { ok, message } => {
            a.set_sandbox_launching(false);
            set_status(a, if ok { "success" } else { "critical" }, message);
            if !ok {
                a.set_connected(false);
            }
        }
        PollMsg::Disconnected { is_error, message } => {
            let was_connected = a.get_connected();
            a.set_connected(false);
            a.set_mode_badge("Disconnected".into());
            if !a.get_sandbox_launching() {
                let keep_existing_error =
                    !was_connected && !is_error && a.get_status_visible() && a.get_status_severity() == "critical";
                if !keep_existing_error {
                    set_status(a, if is_error { "critical" } else { "info" }, message);
                }
            }
        }
        PollMsg::ActionResult { is_setup, is_policy, silent_on_ok, ok, message } => {
            if is_setup {
                a.set_wizard_busy(false);
                if ok {
                    a.set_wizard_error("".into());
                    a.set_show_wizard(false);
                    a.set_wizard_can_cancel(false);
                } else {
                    a.set_wizard_error(message.clone().into());
                }
            }
            if is_policy && ok {
                a.set_policy_dirty(false);
            }
            if !ok || !silent_on_ok {
                set_status(a, if ok { "success" } else { "critical" }, message);
            }
        }
        PollMsg::StorageSnapshot { disks, volumes, partitions } => {
            let (cur_disks, cur_cfg) = UI_SHARED.with(|cell| {
                if let Some(ref shared) = *cell.borrow() {
                    if let Some(ref v) = volumes {
                        *shared.cached_volumes.lock() = v.clone();
                    }
                    if let Some(ref d) = disks {
                        *shared.cached_disks.lock() = d.clone();
                    }
                    let d_snap = shared.cached_disks.lock().clone();
                    let v_snap = shared.cached_volumes.lock().clone();
                    let p_snap = partitions.as_deref().unwrap_or(&[]);
                    let cfg_snap = shared.last_setup_cfg.lock().clone();

                    let mut init = shared.wizard_initialized.lock();
                    if !a.get_configured() && !*init && (!d_snap.is_empty() || !v_snap.is_empty()) {
                        init_wizard_defaults(a, &d_snap, &v_snap, p_snap);
                        *init = true;
                    }
                    (d_snap, cfg_snap)
                } else {
                    (disks.clone().unwrap_or_default(), None)
                }
            });

            if let Some(ref volumes) = volumes {
                let vol_rows: Vec<VolumeRow> = volumes
                    .iter()
                    .map(|v| {
                        let used_ratio = if v.total_bytes == 0 {
                            0.0
                        } else {
                            (v.total_bytes.saturating_sub(v.free_bytes)) as f32 / v.total_bytes as f32
                        };
                        VolumeRow {
                            letter: v.drive_letter.clone().into(),
                            label: v.label.clone().into(),
                            filesystem: v.filesystem.clone().into(),
                            disk_number: v.disk_number.map_or(-1, |n| n as i32),
                            disk_model: v.disk_model.clone().into(),
                            total_gb: bytes_to_gb_i32(v.total_bytes),
                            free_gb: bytes_to_gb_i32(v.free_bytes),
                            max_cache_gb: max_cache_gb_for_free(v.free_bytes),
                            used_ratio,
                            is_ssd: v.is_ssd,
                            is_system: v.is_system,
                            is_virtual: v.is_virtual,
                        }
                    })
                    .collect();
                a.set_volumes(ModelRc::from(Rc::new(VecModel::from(vol_rows))));
            }

            if let Some(ref partitions) = partitions {
                let part_rows: Vec<PartitionRow> = partitions
                    .iter()
                    .map(|p| PartitionRow {
                        disk_number: p.disk_number as i32,
                        disk_model: p.disk_model.clone().into(),
                        partition_number: p.partition_number as i32,
                        size_gb: bytes_to_gb_i32(p.size_bytes),
                        is_opencache_gpt: p.is_opencache_gpt,
                        is_system: p.is_system_disk,
                        is_ssd: p.is_ssd,
                        is_virtual: p.is_virtual,
                        label: p.label.clone().into(),
                        eligible: p.is_opencache_gpt && !p.is_system_disk,
                    })
                    .collect();
                a.set_partitions(ModelRc::from(Rc::new(VecModel::from(part_rows))));
            }

            if let Some(ref disks) = disks {
                let disk_rows: Vec<DiskRow> = disks
                    .iter()
                    .map(|d| DiskRow {
                        number: d.disk_number as i32,
                        model: d.model.clone().into(),
                        size: fmt_disk_size(d.size_bytes).into(),
                        size_gb: bytes_to_gb_i32(d.size_bytes),
                        bus: if d.bus_type.is_empty() {
                            "Storage".into()
                        } else {
                            d.bus_type.clone().into()
                        },
                        letters: d.drive_letters.join(", ").into(),
                        is_ssd: d.is_ssd,
                        is_system: d.is_system_or_boot,
                        is_offline: d.is_offline,
                        is_virtual: d.is_virtual,
                        status: format!(
                            "{}{}",
                            if d.is_system_or_boot {
                                "System/Protected"
                            } else if d.is_virtual {
                                if d.is_ssd { "Virtual SSD" } else { "Virtual HDD" }
                            } else if d.is_ssd {
                                "SSD"
                            } else {
                                "HDD"
                            },
                            if d.is_offline { " (Offline)" } else { "" }
                        )
                        .into(),
                    })
                    .collect();
                a.set_disks(ModelRc::from(Rc::new(VecModel::from(disk_rows))));
            }

            let allowed_drives = errors::cached_drive_letters(&cur_disks, cur_cfg.as_ref());
            a.set_cached_drive_hint(errors::format_drive_list(&allowed_drives).into());
            a.set_cached_drive_example(
                allowed_drives
                    .first()
                    .map_or_else(|| r"D:\Games\MyGame".into(), |d| format!(r"{d}\Games\MyGame"))
                    .into(),
            );
        }
        PollMsg::Connected { setup, telemetry, policy, rules } => {
            let was_connected = a.get_connected();
            a.set_connected(true);
            if !was_connected && a.get_status_severity() == "info" {
                clear_status(a);
            }
            a.set_configured(setup.configured && setup.running);
            a.set_mode_badge(
                match setup.service_mode {
                    ServiceMode::Sandbox => "SANDBOX",
                    ServiceMode::Production => "PRODUCTION",
                }
                .into(),
            );

            let (cur_disks, cur_volumes, trigger_auto_elevate, new_setup_err) = UI_SHARED.with(|cell| {
                if let Some(ref shared) = *cell.borrow() {
                    *shared.last_setup_cfg.lock() = setup.config.clone();

                    let d_snap = shared.cached_disks.lock().clone();
                    let v_snap = shared.cached_volumes.lock().clone();

                    let mut init = shared.wizard_initialized.lock();
                    if !setup.running && !*init && (!d_snap.is_empty() || !v_snap.is_empty()) {
                        if let Some(ref cfg) = setup.config {
                            prefill_wizard_from_config(a, cfg, &v_snap);
                        } else {
                            init_wizard_defaults(a, &d_snap, &v_snap, &[]);
                        }
                        *init = true;
                    }
                    let mut last_err = shared.last_seen_setup_error.lock();
                    let err_changed = if setup.running {
                        *last_err = None;
                        None
                    } else if *last_err != setup.last_error {
                        *last_err = setup.last_error.clone();
                        setup.last_error.clone()
                    } else {
                        None
                    };
                    let elev_arc = if setup.service_mode == ServiceMode::Production
                        && !shared.is_elevated
                        && !shared.auto_elevate_attempted.swap(true, Ordering::SeqCst)
                    {
                        Some(shared.elevating.clone())
                    } else {
                        None
                    };
                    (d_snap, v_snap, elev_arc, err_changed)
                } else {
                    (Vec::new(), Vec::new(), None, None)
                }
            });

            if let Some(elev_arc) = trigger_auto_elevate {
                spawn_relaunch_as_admin(a.as_weak(), elev_arc);
            }

            let allowed_drives = errors::cached_drive_letters(&cur_disks, setup.config.as_ref());
            a.set_cached_drive_hint(errors::format_drive_list(&allowed_drives).into());
            a.set_cached_drive_example(
                allowed_drives
                    .first()
                    .map_or_else(|| r"D:\Games\MyGame".into(), |d| format!(r"{d}\Games\MyGame"))
                    .into(),
            );

            if let Some(ref err) = new_setup_err {
                if !setup.running && !a.get_wizard_busy() {
                    a.set_wizard_error(errors::translate_last_setup_error(err).into());
                }
            }

            let volumes = &cur_volumes;

            // Active config summary
            if let Some(ref cfg) = setup.config {
                let ssd_summary = match &cfg.cache_backend {
                    CacheBackendKind::CacheFile { path } => format!("SSD Cache File ({path})"),
                    CacheBackendKind::DedicatedPartition { disk_number, partition_number } => {
                        format!("SSD Partition (Disk {disk_number} Part {partition_number})")
                    }
                    CacheBackendKind::VirtualMemory => "Virtual SSD (In-Memory)".into(),
                    CacheBackendKind::VirtualTempFile => "Virtual SSD (Temp File)".into(),
                };
                let hdd_summary = if cfg.target_hdd_label.is_empty() {
                    format!("Disk {}", cfg.target_hdd_disk)
                } else {
                    cfg.target_hdd_label.clone()
                };
                a.set_ssd_summary(ssd_summary.clone().into());
                a.set_hdd_summary(hdd_summary.clone().into());
                a.set_active_topology(format!("{ssd_summary}\n-> {hdd_summary}").into());
                a.set_active_backend_detail(
                    format!("Allocated size: {} GB", cfg.cache_size_gb.max(1)).into(),
                );
                let is_part =
                    matches!(cfg.cache_backend, CacheBackendKind::DedicatedPartition { .. });
                a.set_is_partition_backend(is_part);
                a.set_active_cache_gb((cfg.cache_size_gb as i32).max(1));

                // Max resize bound based on host volume if CacheFile (accounts for existing file + 16 GB reserve).
                let mut max_resize = (cfg.cache_size_gb as i32).max(1);
                if let CacheBackendKind::CacheFile { path } = &cfg.cache_backend {
                    if path.len() >= 2 && path.as_bytes()[1] == b':' {
                        let letter =
                            format!("{}:", path.chars().next().unwrap().to_ascii_uppercase());
                        if let Some(v) = volumes.iter().find(|v| v.drive_letter == letter) {
                            max_resize = (max_cache_gb_for_free(v.free_bytes)
                                + cfg.cache_size_gb as i32)
                                .max(cfg.cache_size_gb as i32)
                                .max(1);
                        }
                    }
                } else if setup.service_mode == ServiceMode::Sandbox {
                    max_resize = 256;
                }
                a.set_max_resize_gb(max_resize);
                if a.get_active_nav() != 3 {
                    a.set_resize_gb((cfg.cache_size_gb as i32).clamp(1, max_resize));
                } else if a.get_resize_gb() > max_resize {
                    a.set_resize_gb(max_resize);
                }
            }

            if let Some(t) = telemetry {
                a.set_is_write_back(t.cache_mode == CacheMode::WriteBack);
                a.set_cache_mode_label(
                    match t.cache_mode {
                        CacheMode::WriteThrough => "Write-Through",
                        CacheMode::WriteBack => "Write-Back",
                    }
                    .into(),
                );
                a.set_iscsi_endpoint(
                    format!("{} ({} active)", t.iscsi_endpoint, t.iscsi_connected_sessions)
                        .into(),
                );
                a.set_uptime_text(fmt_uptime(t.uptime_secs).into());
                a.set_hit_rate_pct(t.hit_rate_pct as f32);
                a.set_hit_rate_text(format!("{:.1}%", t.hit_rate_pct).into());
                a.set_cache_usage_text(
                    format!(
                        "{} / {}",
                        fmt_mib(t.cache_used_bytes),
                        fmt_mib(t.cache_capacity_bytes)
                    )
                    .into(),
                );
                let ratio = if t.cache_capacity_bytes == 0 {
                    0.0
                } else {
                    t.cache_used_bytes as f32 / t.cache_capacity_bytes as f32
                };
                a.set_cache_usage_ratio(ratio);
                a.set_io_ssd_text(
                    format!(
                        "Read: {}  |  Written (Wear): {}",
                        fmt_mib(t.bytes_read_from_ssd),
                        fmt_mib(t.bytes_written_to_ssd)
                    )
                    .into(),
                );
                a.set_io_hdd_text(
                    format!(
                        "Read: {}  |  Written: {}",
                        fmt_mib(t.bytes_read_from_hdd),
                        fmt_mib(t.bytes_written_to_hdd)
                    )
                    .into(),
                );
                let speedup = if t.hdd_latency_ewma_us > 0 && t.ssd_latency_ewma_us > 0 {
                    format!(
                        "{:.1}x faster",
                        (t.hdd_latency_ewma_us as f64 / t.ssd_latency_ewma_us.max(1) as f64)
                            .max(1.0)
                    )
                } else {
                    "Ready".into()
                };
                a.set_latency_speedup_text(speedup.into());
                a.set_latency_text(
                    format!(
                        "HDD EWMA: {} us  |  SSD EWMA: {} us",
                        t.hdd_latency_ewma_us, t.ssd_latency_ewma_us
                    )
                    .into(),
                );
                a.set_journal_text(
                    format!(
                        "{} / {} ({:.1}%)",
                        fmt_mib(t.dirty_bytes),
                        fmt_mib(t.journal_capacity_bytes),
                        t.journal_fill_pct
                    )
                    .into(),
                );
                a.set_journal_ratio((t.journal_fill_pct / 100.0) as f32);
                a.set_counters_text(
                    format!(
                        "Hits: {}  |  Misses: {}  |  Dirty Hits: {}  |  Evictions: {}  |  Bypasses: {}",
                        t.read_hits, t.read_misses, t.dirty_hits, t.evictions, t.sequential_bypasses
                    )
                    .into(),
                );
                sync_prewarm_to_ui(a, &t.prewarm);
            }

            if let Some((profile, pol)) = policy {
                UI_SHARED.with(|cell| {
                    if let Some(ref shared) = *cell.borrow() {
                        *shared.last_policy.lock() = Some((profile, pol.clone()));
                    }
                });
                if !a.get_policy_dirty() {
                    sync_policy_to_ui(a, profile, &pol);
                }
            }

            let rule_rows: Vec<RuleRow> = rules
                .into_iter()
                .map(|r| {
                    let (kind, target) = match r.kind {
                        CacheRuleKind::ExcludeExtension(e) => ("Exclude Ext", e),
                        CacheRuleKind::ExcludeFolder(p) => ("Exclude Dir", p),
                        CacheRuleKind::PinFolder(p) => ("Pin Dir", p),
                    };
                    RuleRow {
                        id: r.id as i32,
                        kind: SharedString::from(kind),
                        target: SharedString::from(target),
                        enabled: r.enabled,
                    }
                })
                .collect();
            a.set_rules(ModelRc::from(Rc::new(VecModel::from(rule_rows))));
        }
    }
}
