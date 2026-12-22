//! Minimal Windows Service Control Manager client shared by the UI, tray, and CLI.
//!
//! Every call opens the SCM with `SC_MANAGER_CONNECT` and the service with only the rights the
//! operation needs, so a non-elevated desktop process can query/start/stop the service when the
//! installer grants Interactive Users those rights on the service's security descriptor.
//! `ERROR_ACCESS_DENIED` is surfaced as `io::ErrorKind::PermissionDenied` so callers can fall
//! back to a UAC-elevated helper.

use std::io;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_NOT_ACTIVE,
    ERROR_SERVICE_CANNOT_ACCEPT_CTRL, WIN32_ERROR,
};
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
    StartServiceW, SC_HANDLE, SC_MANAGER_CONNECT, SERVICE_CHANGE_CONFIG,
    SERVICE_CONFIG_PRESHUTDOWN_INFO, SERVICE_CONTROL_STOP, SERVICE_PRESHUTDOWN_INFO,
    SERVICE_QUERY_STATUS, SERVICE_START, SERVICE_STATUS, SERVICE_STOP,
};

/// Name of the production Windows Service registered by the installer.
pub const SERVICE_NAME: &str = "OpenWinCache";

/// Longest Windows waits for the service during shutdown (its default is 10 s). An upper bound only:
/// Windows continues as soon as the service has stopped, normally within a second or two.
pub const PRESHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    NotInstalled,
    Stopped,
    StartPending,
    StopPending,
    Running,
    /// Continue/pause pending or paused (never used by OpenWinCache, reported for completeness).
    Other(u32),
}

impl ServiceState {
    fn from_raw(state: u32) -> Self {
        match state {
            1 => ServiceState::Stopped,
            2 => ServiceState::StartPending,
            3 => ServiceState::StopPending,
            4 => ServiceState::Running,
            other => ServiceState::Other(other),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ServiceState::NotInstalled => "not installed",
            ServiceState::Stopped => "stopped",
            ServiceState::StartPending => "starting",
            ServiceState::StopPending => "stopping",
            ServiceState::Running => "running",
            ServiceState::Other(_) => "unknown",
        }
    }
}

struct ScHandle(SC_HANDLE);

impl Drop for ScHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseServiceHandle(self.0);
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn win32_code(e: &windows::core::Error) -> u32 {
    (e.code().0 as u32) & 0xFFFF
}

fn is_code(e: &windows::core::Error, c: WIN32_ERROR) -> bool {
    e.code() == c.to_hresult()
}

fn to_io(e: windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error(win32_code(&e) as i32)
}

/// Opens the service. `Ok(None)` means the service is not installed.
fn open_service(name: &str, access: u32) -> io::Result<Option<ScHandle>> {
    let scm = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
        .map_err(to_io)?;
    let scm = ScHandle(scm);
    let wname = wide(name);
    match unsafe { OpenServiceW(scm.0, PCWSTR(wname.as_ptr()), access) } {
        Ok(h) => Ok(Some(ScHandle(h))),
        Err(e) if is_code(&e, ERROR_SERVICE_DOES_NOT_EXIST) => Ok(None),
        Err(e) => Err(to_io(e)),
    }
}

/// Returns the current SCM state of `name`.
pub fn query(name: &str) -> io::Result<ServiceState> {
    let Some(svc) = open_service(name, SERVICE_QUERY_STATUS)? else {
        return Ok(ServiceState::NotInstalled);
    };
    let mut st = SERVICE_STATUS::default();
    unsafe { QueryServiceStatus(svc.0, &mut st) }.map_err(to_io)?;
    Ok(ServiceState::from_raw(st.dwCurrentState.0))
}

/// Asks the SCM to start `name`. Returns immediately (does not wait for `Running`).
/// Already-running services are treated as success.
pub fn start(name: &str) -> io::Result<()> {
    let Some(svc) = open_service(name, SERVICE_START | SERVICE_QUERY_STATUS)? else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("the {name} service is not installed"),
        ));
    };
    match unsafe { StartServiceW(svc.0, None) } {
        Ok(()) => Ok(()),
        Err(e) if is_code(&e, ERROR_SERVICE_ALREADY_RUNNING) => Ok(()),
        Err(e) => Err(to_io(e)),
    }
}

/// Sends `SERVICE_CONTROL_STOP` to `name`. Returns immediately (does not wait for `Stopped`).
/// Already-stopped / not-installed services are treated as success.
pub fn stop(name: &str) -> io::Result<()> {
    let Some(svc) = open_service(name, SERVICE_STOP | SERVICE_QUERY_STATUS)? else {
        return Ok(());
    };
    let mut st = SERVICE_STATUS::default();
    match unsafe { ControlService(svc.0, SERVICE_CONTROL_STOP, &mut st) } {
        Ok(()) => Ok(()),
        Err(e) if is_code(&e, ERROR_SERVICE_NOT_ACTIVE) => Ok(()),
        // Already stopping (STOP_PENDING) or still starting: the caller waits on the state instead.
        Err(e) if is_code(&e, ERROR_SERVICE_CANNOT_ACCEPT_CTRL) => Ok(()),
        Err(e) => Err(to_io(e)),
    }
}

/// Sets how long Windows waits for `name` during shutdown. Requires administrator rights.
pub fn set_preshutdown_timeout(name: &str, timeout: Duration) -> io::Result<()> {
    let Some(svc) = open_service(name, SERVICE_CHANGE_CONFIG)? else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("the {name} service is not installed"),
        ));
    };
    let info = SERVICE_PRESHUTDOWN_INFO { dwPreshutdownTimeout: timeout.as_millis() as u32 };
    unsafe {
        ChangeServiceConfig2W(svc.0, SERVICE_CONFIG_PRESHUTDOWN_INFO, Some(&info as *const _ as *const _))
    }
    .map_err(to_io)
}

/// Polls the service state until `done(state)` returns true or `timeout` elapses.
/// Returns the last observed state (callers check it against what they wanted).
pub fn wait_until(
    name: &str,
    timeout: Duration,
    mut done: impl FnMut(ServiceState) -> bool,
) -> io::Result<ServiceState> {
    let deadline = Instant::now() + timeout;
    loop {
        let st = query(name)?;
        if done(st) || Instant::now() >= deadline {
            return Ok(st);
        }
        std::thread::sleep(Duration::from_millis(75));
    }
}

/// Stops `name` and waits until it reports `Stopped` (or is not installed).
pub fn stop_and_wait(name: &str, timeout: Duration) -> io::Result<ServiceState> {
    stop(name)?;
    let st = wait_until(name, timeout, |s| {
        matches!(s, ServiceState::Stopped | ServiceState::NotInstalled)
    })?;
    // A service that was START_PENDING when we asked may only accept STOP once it is running.
    if st == ServiceState::Running {
        stop(name)?;
        return wait_until(name, timeout, |s| {
            matches!(s, ServiceState::Stopped | ServiceState::NotInstalled)
        });
    }
    Ok(st)
}
