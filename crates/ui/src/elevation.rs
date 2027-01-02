//! Applies administrator-only changes without elevating the UI itself.
//!
//! The UI always runs as the signed-in user. The service decides which requests need an elevated
//! client; when it refuses one, the UI asks Windows (UAC) to start the installed
//! `openwincache-cli.exe` once with exactly those requests. See `openwincache_protocol::elevated`
//! for the security properties.

use openwincache_protocol::{elevated, pipe, svcctl, IpcRequest, IpcResponse, DEFAULT_PIPE_NAME};
use std::io;
use std::time::Duration;

/// What happened to a list of requests.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Replies in request order. Shorter than the request list if the service became unreachable.
    Replies(Vec<Reply>),
    /// The user declined the Windows prompt; nothing was changed.
    Declined,
    /// The helper could not be used; nothing was changed.
    Unavailable(String),
    /// The helper ran, but its result is unknown.
    Unknown(String),
}

/// A reply from the service, or why there is none.
#[derive(Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // a handful exist, briefly
pub enum Reply {
    Service(IpcResponse),
    Transport(io::ErrorKind, String),
}

pub fn is_elevated() -> bool {
    pipe::is_current_process_elevated()
}

/// Sends `reqs` to the service, going through the elevated helper if the service asks for
/// administrator rights. `on_approved` runs when the user accepted the Windows prompt.
pub fn apply(
    pipe_name: &str,
    reqs: &[IpcRequest],
    owner_hwnd: isize,
    on_prompt: impl FnOnce(),
    on_approved: impl FnOnce(),
) -> Outcome {
    let direct = |r: &IpcRequest| pipe::request(pipe_name, r, r.reply_timeout());
    // The helper only serves the installed service, never a sandbox or custom pipe.
    let can_elevate = pipe_name.eq_ignore_ascii_case(DEFAULT_PIPE_NAME) && !is_elevated();
    apply_with(reqs, direct, can_elevate, |reqs| {
        on_prompt();
        run_helper(reqs, owner_hwnd, on_approved)
    })
}

fn apply_with(
    reqs: &[IpcRequest],
    direct: impl Fn(&IpcRequest) -> io::Result<IpcResponse>,
    can_elevate: bool,
    elevate: impl FnOnce(&[IpcRequest]) -> Outcome,
) -> Outcome {
    let mut replies = Vec::with_capacity(reqs.len());
    for (i, req) in reqs.iter().enumerate() {
        match direct(req) {
            // Only before anything was applied, so the user approves the whole list at once.
            Ok(IpcResponse::Error { code, .. }) if i == 0 && can_elevate && code == "access_denied" => {
                return elevate(reqs);
            }
            Ok(r) => replies.push(Reply::Service(r)),
            Err(e) => {
                replies.push(Reply::Transport(e.kind(), e.to_string()));
                break;
            }
        }
    }
    Outcome::Replies(replies)
}

fn run_helper(reqs: &[IpcRequest], owner_hwnd: isize, on_approved: impl FnOnce()) -> Outcome {
    let prepared = elevated::encode_requests(reqs)
        .and_then(|json| elevated::new_nonce().map(|nonce| (nonce, json)));
    let (nonce, json) = match prepared {
        Ok(p) => p,
        Err(e) => return Outcome::Unavailable(e.to_string()),
    };
    let helper = match launch_cli(&elevated::helper_params(&nonce, &json), owner_hwnd) {
        Ok(h) => h,
        Err(LaunchError::Declined) => return Outcome::Declined,
        Err(LaunchError::Failed(e)) => return Outcome::Unavailable(e),
    };
    on_approved();
    let budget = reqs.iter().map(IpcRequest::reply_timeout).sum::<Duration>() + Duration::from_secs(30);
    match read_report(&nonce, &helper, budget) {
        Ok(report) if report.replies.len() <= reqs.len() => {
            let reply = |r| match r {
                IpcResponse::Error { code, message } if code == "transport" => {
                    Reply::Transport(io::ErrorKind::Other, message)
                }
                r => Reply::Service(r),
            };
            Outcome::Replies(report.replies.into_iter().map(reply).collect())
        }
        // No details, but the exit code still tells whether everything was applied.
        other => match helper.wait_exit(budget) {
            Some(elevated::EXIT_APPLIED) => Outcome::Replies(
                reqs.iter().map(|_| Reply::Service(IpcResponse::Ok(String::new()))).collect(),
            ),
            Some(elevated::EXIT_REJECTED) => {
                Outcome::Unavailable("the helper rejected the request".into())
            }
            code => Outcome::Unknown(format!("no result ({other:?}, exit code {code:?})")),
        },
    }
}

fn read_report(nonce: &str, helper: &Process, budget: Duration) -> io::Result<elevated::ApplyReport> {
    let reader = loop {
        // Look at the process first: if it is gone, this open is the last one worth trying.
        let exited = helper.wait_exit(Duration::from_millis(50)).is_some();
        if let Some(r) = pipe::result::ResultReader::open(nonce)? {
            break r;
        }
        if exited {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    };
    let body = reader.read(budget)?;
    serde_json::from_slice(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Starts the service through UAC. Only needed for old installs whose service does not let
/// interactive users start it. Returns whether the user approved.
pub fn start_service(owner_hwnd: isize) -> Result<bool, String> {
    match launch_cli("service start --timeout 60", owner_hwnd) {
        Ok(h) => {
            h.wait_exit(Duration::from_secs(70));
            Ok(true)
        }
        Err(LaunchError::Declined) => Ok(false),
        Err(LaunchError::Failed(e)) => Err(e),
    }
}

enum LaunchError {
    Declined,
    Failed(String),
}

struct Process(windows::Win32::Foundation::HANDLE);

impl Process {
    /// Exit code, or `None` if it is still running after `timeout`.
    fn wait_exit(&self, timeout: Duration) -> Option<u32> {
        use windows::Win32::Foundation::WAIT_OBJECT_0;
        use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
        let ms = timeout.as_millis().min(u32::MAX as u128 - 1) as u32;
        let mut code = 0u32;
        unsafe {
            (WaitForSingleObject(self.0, ms) == WAIT_OBJECT_0
                && GetExitCodeProcess(self.0, &mut code).is_ok())
            .then_some(code)
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// Runs the installed CLI elevated. The executable comes from the directory the Windows Service
/// runs from (writable only by administrators), never from wherever this UI happens to be.
fn launch_cli(params: &str, owner_hwnd: isize) -> Result<Process, LaunchError> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let exe = match svcctl::trusted_install_exe("openwincache-cli.exe") {
        Ok(Some(exe)) => exe,
        Ok(None) => return Err(LaunchError::Failed("the OpenWinCache service is not installed".into())),
        Err(e) => return Err(LaunchError::Failed(e.to_string())),
    };
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(Some(0)).collect::<Vec<u16>>();
    let file = wide(exe.as_os_str());
    let params = wide(params.as_ref());
    // Start in the install directory instead of inheriting ours.
    let dir = wide(exe.parent().unwrap_or(&exe).as_os_str());

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }
    let _com = ComGuard(
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.is_ok(),
    );

    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: HWND(owner_hwnd as *mut std::ffi::c_void),
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        lpDirectory: PCWSTR(dir.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    match unsafe { ShellExecuteExW(&mut sei) } {
        Ok(()) if sei.hProcess.is_invalid() => {
            Err(LaunchError::Failed("Windows did not start the helper".into()))
        }
        Ok(()) => Ok(Process(sei.hProcess)),
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Err(LaunchError::Declined),
        Err(e) => Err(LaunchError::Failed(e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    fn denied() -> IpcResponse {
        IpcResponse::Error { code: "access_denied".into(), message: String::new() }
    }
    fn ok() -> IpcResponse {
        IpcResponse::Ok(String::new())
    }
    const REQS: [IpcRequest; 3] =
        [IpcRequest::RemoveRule(1), IpcRequest::RemoveRule(2), IpcRequest::RemoveRule(3)];

    #[test]
    fn no_prompt_when_the_service_accepts_the_request() {
        let out = apply_with(&REQS, |_| Ok(ok()), true, |_| panic!("must not prompt"));
        assert!(matches!(out, Outcome::Replies(r) if r.len() == 3));
    }

    #[test]
    fn one_prompt_for_the_whole_list_and_nothing_sent_twice() {
        let sent = Cell::new(0);
        let prompted = RefCell::new(Vec::new());
        let out = apply_with(
            &REQS,
            |_| {
                sent.set(sent.get() + 1);
                Ok(denied())
            },
            true,
            |r| {
                prompted.borrow_mut().extend_from_slice(r);
                Outcome::Declined
            },
        );
        assert_eq!(out, Outcome::Declined);
        assert_eq!(sent.get(), 1);
        assert_eq!(*prompted.borrow(), REQS);
    }

    #[test]
    fn never_prompts_for_other_services_or_when_already_elevated() {
        let out = apply_with(&REQS[..1], |_| Ok(denied()), false, |_| panic!("must not prompt"));
        assert_eq!(out, Outcome::Replies(vec![Reply::Service(denied())]));
    }

    #[test]
    fn stops_when_the_service_is_unreachable() {
        let out = apply_with(
            &REQS,
            |r| match r {
                IpcRequest::RemoveRule(1) => Ok(ok()),
                _ => Err(io::ErrorKind::TimedOut.into()),
            },
            true,
            |_| panic!("must not prompt"),
        );
        let Outcome::Replies(r) = out else { panic!() };
        assert!(matches!(r[..], [Reply::Service(_), Reply::Transport(io::ErrorKind::TimedOut, _)]));
    }

    #[test]
    fn disallowed_requests_never_reach_the_prompt() {
        let out = run_helper(&[IpcRequest::Shutdown], 0, || panic!("must not launch"));
        assert!(matches!(out, Outcome::Unavailable(_)));
    }
}
