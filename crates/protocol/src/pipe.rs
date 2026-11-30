//! Length-prefixed JSON over Windows Named Pipes: client + multi-client overlapped server.
//!
//! Frame: `u32` little-endian length, then a JSON payload (max 4 MiB).
//! The server uses overlapped I/O and `WaitForMultipleObjects([io_event, shutdown_event])`
//! so `PipeServer::shutdown()` never blocks indefinitely.

use crate::{IpcRequest, IpcResponse};
use std::ffi::c_void;
use std::io;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_BUSY,
    ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, HANDLE, HLOCAL, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, RevertToSelf, TokenElevation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, ImpersonateNamedPipeClient,
    WaitNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken, SetEvent,
    WaitForMultipleObjects, INFINITE,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

pub const MAX_FRAME: usize = 4 * 1024 * 1024;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn werr(e: windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error((e.code().0 & 0xFFFF) as i32)
}

fn is_code(e: &windows::core::Error, c: windows::Win32::Foundation::WIN32_ERROR) -> bool {
    e.code() == c.to_hresult()
}

#[derive(Clone, Copy)]
struct SendHandle(isize);
unsafe impl Send for SendHandle {}
unsafe impl Sync for SendHandle {}
impl SendHandle {
    fn new(h: HANDLE) -> Self {
        SendHandle(h.0 as isize)
    }
    fn get(&self) -> HANDLE {
        HANDLE(self.0 as *mut c_void)
    }
}

// ---------------------------------------------------------------- client side

fn sync_read_exact(h: HANDLE, buf: &mut [u8]) -> io::Result<()> {
    let mut done = 0;
    while done < buf.len() {
        let mut n = 0u32;
        let r = unsafe { ReadFile(h, Some(&mut buf[done..]), Some(&mut n), None) };
        match r {
            Ok(()) => {
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                done += n as usize;
            }
            Err(e) if is_code(&e, ERROR_BROKEN_PIPE) => {
                return Err(io::ErrorKind::UnexpectedEof.into())
            }
            Err(e) => return Err(werr(e)),
        }
    }
    Ok(())
}

fn sync_write_all(h: HANDLE, buf: &[u8]) -> io::Result<()> {
    let mut done = 0;
    while done < buf.len() {
        let mut n = 0u32;
        unsafe { WriteFile(h, Some(&buf[done..]), Some(&mut n), None) }.map_err(werr)?;
        done += n as usize;
    }
    Ok(())
}

/// Connects to `pipe_name`, sends one request, and returns the reply.
pub fn request(pipe_name: &str, req: &IpcRequest, timeout: Duration) -> io::Result<IpcResponse> {
    let name = wide(pipe_name);
    let start = Instant::now();
    let handle = loop {
        let r = unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                0xC000_0000, // GENERIC_READ | GENERIC_WRITE (no FILE_CREATE_PIPE_INSTANCE)
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                HANDLE::default(),
            )
        };
        match r {
            Ok(h) => break h,
            Err(e) if is_code(&e, ERROR_PIPE_BUSY) => {
                let left = timeout.saturating_sub(start.elapsed());
                if left.is_zero() {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                unsafe {
                    let _ = WaitNamedPipeW(PCWSTR(name.as_ptr()), left.as_millis().min(5000) as u32);
                }
            }
            Err(e) => return Err(werr(e)),
        }
    };
    let result = (|| {
        let payload = serde_json::to_vec(req).map_err(io::Error::other)?;
        if payload.len() > MAX_FRAME {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "frame too large"));
        }
        let mut frame = Vec::with_capacity(4 + payload.len());
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(&payload);
        sync_write_all(handle, &frame)?;
        let mut len = [0u8; 4];
        sync_read_exact(handle, &mut len)?;
        let len = u32::from_le_bytes(len) as usize;
        if len > MAX_FRAME {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
        }
        let mut body = vec![0u8; len];
        sync_read_exact(handle, &mut body)?;
        serde_json::from_slice(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    })();
    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}

// ---------------------------------------------------------------- server side

struct Event(SendHandle);
impl Event {
    fn new() -> io::Result<Self> {
        let h = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.map_err(werr)?;
        Ok(Event(SendHandle::new(h)))
    }
    fn handle(&self) -> HANDLE {
        self.0.get()
    }
}
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0.get());
        }
    }
}

/// Overlapped I/O wrapper that can be interrupted by the shutdown event.
/// Returns number of bytes transferred, or `Interrupted` on shutdown.
fn overlapped_io(
    h: HANDLE,
    shutdown: HANDLE,
    start: impl FnOnce(*mut OVERLAPPED) -> windows::core::Result<()>,
) -> io::Result<usize> {
    let ev = Event::new()?;
    let mut ov = OVERLAPPED { hEvent: ev.handle(), ..Default::default() };
    match start(&mut ov) {
        Ok(()) => {}
        Err(e) if is_code(&e, ERROR_IO_PENDING) => {
            let w = unsafe { WaitForMultipleObjects(&[ev.handle(), shutdown], false, INFINITE) };
            if w.0 != WAIT_OBJECT_0.0 {
                unsafe {
                    let _ = CancelIoEx(h, Some(&ov));
                    let mut n = 0u32;
                    let _ = GetOverlappedResult(h, &ov, &mut n, true);
                }
                return Err(io::ErrorKind::Interrupted.into());
            }
        }
        Err(e) if is_code(&e, ERROR_BROKEN_PIPE) || is_code(&e, ERROR_PIPE_NOT_CONNECTED) => {
            return Ok(0)
        }
        Err(e) => return Err(werr(e)),
    }
    let mut n = 0u32;
    match unsafe { GetOverlappedResult(h, &ov, &mut n, false) } {
        Ok(()) => Ok(n as usize),
        Err(e) if is_code(&e, ERROR_BROKEN_PIPE) || is_code(&e, ERROR_PIPE_NOT_CONNECTED) => Ok(0),
        Err(e) => Err(werr(e)),
    }
}

fn srv_read_exact(h: HANDLE, shutdown: HANDLE, buf: &mut [u8]) -> io::Result<()> {
    let mut done = 0;
    while done < buf.len() {
        let slice = &mut buf[done..];
        let n = overlapped_io(h, shutdown, |ov| unsafe { ReadFile(h, Some(slice), None, Some(ov)) })?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        done += n;
    }
    Ok(())
}

fn srv_write_all(h: HANDLE, shutdown: HANDLE, buf: &[u8]) -> io::Result<()> {
    let mut done = 0;
    while done < buf.len() {
        let slice = &buf[done..];
        let n = overlapped_io(h, shutdown, |ov| unsafe { WriteFile(h, Some(slice), None, Some(ov)) })?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        done += n;
    }
    Ok(())
}

/// Checks whether the current process token is elevated (Administrator).
pub fn is_current_process_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        let mut elevated = false;
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_ok() {
            let mut te = TOKEN_ELEVATION::default();
            let mut ret = 0u32;
            if GetTokenInformation(
                token,
                TokenElevation,
                Some(&mut te as *mut _ as *mut c_void),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret,
            )
            .is_ok()
            {
                elevated = te.TokenIsElevated != 0;
            }
            let _ = CloseHandle(token);
        }
        elevated
    }
}

/// Checks whether the pipe client's token is elevated (must be called after reading data).
pub fn is_client_elevated(pipe: HANDLE) -> bool {
    unsafe {
        if ImpersonateNamedPipeClient(pipe).is_err() {
            return false;
        }
        let mut token = HANDLE::default();
        let mut elevated = false;
        if OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut token).is_ok() {
            let mut te = TOKEN_ELEVATION::default();
            let mut ret = 0u32;
            if GetTokenInformation(
                token,
                TokenElevation,
                Some(&mut te as *mut _ as *mut c_void),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret,
            )
            .is_ok()
            {
                elevated = te.TokenIsElevated != 0;
            }
            let _ = CloseHandle(token);
        }
        let _ = RevertToSelf();
        elevated
    }
}

pub type Handler = dyn Fn(IpcRequest) -> IpcResponse + Send + Sync + 'static;

pub struct PipeServer {
    shutdown: Arc<Event>,
    thread: Option<JoinHandle<()>>,
    pub name: String,
}

/// SDDL for production pipes created by LocalSystem:
/// - LocalSystem (SY), Builtin Admins (BA), and Owner Rights (OW): full access (GA)
/// - Authenticated Users (AU): read/write data + attributes + synchronize (`0x0012019b`),
///   deliberately excluding `FILE_CREATE_PIPE_INSTANCE` (0x4) so unprivileged users can connect
///   for read-only telemetry while `is_client_elevated` enforces admin for mutating calls.
const PROD_PIPE_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)(A;;0x0012019b;;;AU)";

fn create_instance(name: &[u16], first: bool, with_prod_dacl: bool) -> io::Result<HANDLE> {
    let mut mode = PIPE_ACCESS_DUPLEX.0 | FILE_FLAG_OVERLAPPED.0;
    if first {
        mode |= FILE_FLAG_FIRST_PIPE_INSTANCE.0;
    }

    let mut sd = PSECURITY_DESCRIPTOR::default();
    let mut sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: false.into(),
    };
    let sa_opt = if with_prod_dacl {
        let sddl = wide(PROD_PIPE_SDDL);
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(sddl.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
        };
        if ok.is_ok() && !sd.0.is_null() {
            sa.lpSecurityDescriptor = sd.0;
            Some(&sa as *const SECURITY_ATTRIBUTES)
        } else {
            None
        }
    } else {
        None
    };

    let h = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(mode),
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            255,
            64 * 1024,
            64 * 1024,
            0,
            sa_opt,
        )
    };
    let err = if h == INVALID_HANDLE_VALUE || h.is_invalid() {
        Some(io::Error::from_raw_os_error(unsafe { GetLastError() }.0 as i32))
    } else {
        None
    };
    if !sd.0.is_null() {
        unsafe {
            let _ = LocalFree(HLOCAL(sd.0));
        }
    }
    if let Some(e) = err {
        return Err(e);
    }
    Ok(h)
}

/// Starts a multi-client Named Pipe server.
/// `enforce_admin`: when true (production), requests with `requires_admin()` from a non-elevated
/// client are rejected with `access_denied`, and the pipe DACL grants Authenticated Users
/// connect/read/write access (without `FILE_CREATE_PIPE_INSTANCE`) so non-elevated UIs can view
/// telemetry from a `LocalSystem` service. In sandbox mode pass `false`.
pub fn serve(
    pipe_name: &str,
    enforce_admin: bool,
    handler: Arc<Handler>,
) -> io::Result<PipeServer> {
    let name = wide(pipe_name);
    let first = create_instance(&name, true, enforce_admin)?;
    let shutdown = Arc::new(Event::new()?);
    let sd = shutdown.clone();
    let first = SendHandle::new(first);
    let thread = std::thread::Builder::new().name("owc-pipe-accept".into()).spawn(move || {
        let mut workers: Vec<JoinHandle<()>> = Vec::new();
        let mut next = Some(first.get());
        loop {
            let inst = match next.take() {
                Some(h) => h,
                None => match create_instance(&name, false, enforce_admin) {
                    Ok(h) => h,
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(50));
                        if unsafe { WaitForMultipleObjects(&[sd.handle()], false, 0) }.0
                            == WAIT_OBJECT_0.0
                        {
                            break;
                        }
                        continue;
                    }
                },
            };
            let connected = overlapped_connect(inst, sd.handle());
            match connected {
                Ok(()) => {
                    // Create the replacement listening instance BEFORE spawning the worker so the
                    // pipe never transiently drops to 0 open instances under concurrent load.
                    next = create_instance(&name, false, enforce_admin).ok();
                    let h = SendHandle::new(inst);
                    let handler = handler.clone();
                    let sd2 = sd.clone();
                    workers.retain(|w| !w.is_finished());
                    if let Ok(j) = std::thread::Builder::new().name("owc-pipe-client".into()).spawn(
                        move || {
                            client_session(h.get(), sd2.handle(), enforce_admin, &*handler);
                            unsafe {
                                // Only flush unread bytes when the client ended normally; during
                                // service shutdown, disconnect immediately so a lagging client
                                // cannot stall teardown.
                                let shutting_down =
                                    WaitForMultipleObjects(&[sd2.handle()], false, 0).0
                                        == WAIT_OBJECT_0.0;
                                if !shutting_down {
                                    let _ = FlushFileBuffers(h.get());
                                }
                                let _ = DisconnectNamedPipe(h.get());
                                let _ = CloseHandle(h.get());
                            }
                        },
                    ) {
                        workers.push(j);
                    } else {
                        unsafe {
                            let _ = CloseHandle(h.get());
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                    unsafe {
                        let _ = CloseHandle(inst);
                    }
                    break;
                }
                Err(_) => {
                    // Transient client disconnect before ConnectNamedPipe completed; close this
                    // instance and keep serving unless shutdown was requested.
                    unsafe {
                        let _ = CloseHandle(inst);
                    }
                    if unsafe { WaitForMultipleObjects(&[sd.handle()], false, 0) }.0
                        == WAIT_OBJECT_0.0
                    {
                        break;
                    }
                }
            }
        }
        if let Some(h) = next.take() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
        for w in workers {
            let _ = w.join();
        }
    })?;
    Ok(PipeServer { shutdown, thread: Some(thread), name: pipe_name.to_string() })
}

fn overlapped_connect(inst: HANDLE, shutdown: HANDLE) -> io::Result<()> {
    let ev = Event::new()?;
    let mut ov = OVERLAPPED { hEvent: ev.handle(), ..Default::default() };
    match unsafe { ConnectNamedPipe(inst, Some(&mut ov)) } {
        Ok(()) => Ok(()),
        Err(e) if is_code(&e, ERROR_PIPE_CONNECTED) => Ok(()),
        Err(e) if is_code(&e, ERROR_IO_PENDING) => {
            let w = unsafe { WaitForMultipleObjects(&[ev.handle(), shutdown], false, INFINITE) };
            if w.0 == WAIT_OBJECT_0.0 {
                Ok(())
            } else {
                unsafe {
                    let _ = CancelIoEx(inst, Some(&ov));
                    let mut n = 0u32;
                    let _ = GetOverlappedResult(inst, &ov, &mut n, true);
                }
                Err(io::ErrorKind::Interrupted.into())
            }
        }
        Err(e) => Err(werr(e)),
    }
}

fn client_session(h: HANDLE, shutdown: HANDLE, enforce_admin: bool, handler: &Handler) {
    loop {
        let mut len = [0u8; 4];
        if srv_read_exact(h, shutdown, &mut len).is_err() {
            return;
        }
        let len = u32::from_le_bytes(len) as usize;
        if len > MAX_FRAME {
            return;
        }
        let mut body = vec![0u8; len];
        if srv_read_exact(h, shutdown, &mut body).is_err() {
            return;
        }
        let resp = match serde_json::from_slice::<IpcRequest>(&body) {
            Err(e) => IpcResponse::Error { code: "bad_request".into(), message: e.to_string() },
            Ok(req) => {
                if enforce_admin && req.requires_admin() && !is_client_elevated(h) {
                    IpcResponse::Error {
                        code: "access_denied".into(),
                        message: "administrator privileges required".into(),
                    }
                } else {
                    handler(req)
                }
            }
        };
        let payload = match serde_json::to_vec(&resp) {
            Ok(p) => p,
            Err(_) => return,
        };
        let mut frame = Vec::with_capacity(4 + payload.len());
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(&payload);
        if srv_write_all(h, shutdown, &frame).is_err() {
            return;
        }
    }
}

impl PipeServer {
    /// Signals shutdown and joins all server threads. Never blocks indefinitely.
    pub fn shutdown(mut self) {
        self.stop();
    }
    fn stop(&mut self) {
        unsafe {
            let _ = SetEvent(self.shutdown.handle());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for PipeServer {
    fn drop(&mut self) {
        self.stop();
    }
}
