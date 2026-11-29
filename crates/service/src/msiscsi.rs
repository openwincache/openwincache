//! Production-only dynamic bindings to Microsoft's `iscsidsc.dll` (`MSiSCSI` initiator).
//! Never invoked in sandbox or test mode.

use std::ffi::c_void;
use std::io;
use std::time::{Duration, Instant};
use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, StartServiceW,
    SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS,
};

const ISDSC_TARGET_ALREADY_EXISTS: u32 = 0xEFFF_0007;
const ISDSC_SESSION_BUSY: u32 = 0xEFFF_000E;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Ensures the Windows `MSiSCSI` initiator service is running, starting it if needed and waiting
/// up to 15 seconds until SCM reports `SERVICE_RUNNING`.
pub fn ensure_msiscsi_running() -> io::Result<()> {
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)
            .map_err(|e| io::Error::from_raw_os_error((e.code().0 & 0xFFFF) as i32))?;
        let name = wide("MSiSCSI");
        let svc = OpenServiceW(scm, PCWSTR(name.as_ptr()), SERVICE_QUERY_STATUS | SERVICE_START);
        let res = match svc {
            Ok(s) => {
                let mut st = SERVICE_STATUS::default();
                let mut out = QueryServiceStatus(s, &mut st)
                    .map_err(|e| io::Error::from_raw_os_error((e.code().0 & 0xFFFF) as i32));
                if out.is_ok() && st.dwCurrentState != SERVICE_RUNNING {
                    if let Err(e) = StartServiceW(s, None) {
                        let code = (e.code().0 & 0xFFFF) as i32;
                        // ERROR_SERVICE_ALREADY_RUNNING (1056) is fine; continue polling.
                        if code != 1056 {
                            out = Err(io::Error::from_raw_os_error(code));
                        }
                    }
                    if out.is_ok() {
                        let deadline = Instant::now() + Duration::from_secs(15);
                        loop {
                            if QueryServiceStatus(s, &mut st).is_ok()
                                && st.dwCurrentState == SERVICE_RUNNING
                            {
                                break;
                            }
                            if Instant::now() >= deadline {
                                out = Err(io::Error::new(
                                    io::ErrorKind::TimedOut,
                                    "timed out waiting for Windows MSiSCSI service to reach SERVICE_RUNNING",
                                ));
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(200));
                        }
                    }
                }
                let _ = CloseServiceHandle(s);
                out
            }
            Err(e) => Err(io::Error::from_raw_os_error((e.code().0 & 0xFFFF) as i32)),
        };
        let _ = CloseServiceHandle(scm);
        res
    }
}

#[repr(C)]
struct IscsiTargetPortalW {
    symbolic_name: [u16; 256],
    address: [u16; 256],
    socket: u16,
}

#[repr(C)]
struct IscsiLoginOptions {
    version: u32,
    information_specified: u32,
    login_flags: u32,
    auth_type: u32,
    header_digest: u32,
    data_digest: u32,
    maximum_connections: u32,
    default_time2_wait: u32,
    default_time2_retain: u32,
    username_length: u32,
    password_length: u32,
    username: *mut u8,
    password: *mut u8,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct IscsiUniqueSessionId {
    pub adapter_unique: u64,
    pub adapter_specific: u64,
}

type FnAddStaticTarget = unsafe extern "system" fn(
    target_name: PCWSTR,
    target_alias: PCWSTR,
    target_flags: u32,
    persist: i32,
    mappings: *const c_void,
    login_options: *const IscsiLoginOptions,
    target_portal: *const IscsiTargetPortalW,
) -> u32;

type FnRemoveStaticTarget = unsafe extern "system" fn(target_name: PCWSTR) -> u32;

type FnLoginTarget = unsafe extern "system" fn(
    target_name: PCWSTR,
    is_informational: i32,
    initiator_instance: PCWSTR,
    initiator_port_num: u32,
    target_portal: *const IscsiTargetPortalW,
    security_flags: u64,
    mappings: *const c_void,
    login_options: *const IscsiLoginOptions,
    key_size: u32,
    key: *const u8,
    is_persistent: i32,
    unique_session_id: *mut IscsiUniqueSessionId,
    unique_connection_id: *mut IscsiUniqueSessionId,
) -> u32;

type FnLogoutTarget = unsafe extern "system" fn(unique_session_id: *const IscsiUniqueSessionId) -> u32;

pub struct MsIscsiApi {
    dll: HMODULE,
}

unsafe impl Send for MsIscsiApi {}
unsafe impl Sync for MsIscsiApi {}

impl MsIscsiApi {
    pub fn load() -> io::Result<Self> {
        let name = wide("iscsidsc.dll");
        let dll = unsafe { LoadLibraryW(PCWSTR(name.as_ptr())) }
            .map_err(|e| io::Error::from_raw_os_error((e.code().0 & 0xFFFF) as i32))?;
        Ok(MsIscsiApi { dll })
    }

    fn portal(ip: &str, port: u16) -> IscsiTargetPortalW {
        let mut p = IscsiTargetPortalW { symbolic_name: [0; 256], address: [0; 256], socket: port };
        for (i, u) in ip.encode_utf16().take(255).enumerate() {
            p.address[i] = u;
        }
        p
    }

    pub fn add_and_login_loopback(
        &self,
        target_iqn: &str,
        ip: &str,
        port: u16,
    ) -> io::Result<IscsiUniqueSessionId> {
        let add_fn: FnAddStaticTarget = unsafe {
            let p = GetProcAddress(self.dll, PCSTR(b"AddIScsiStaticTargetW\0".as_ptr()))
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "AddIScsiStaticTargetW"))?;
            std::mem::transmute(p)
        };
        let login_fn: FnLoginTarget = unsafe {
            let p = GetProcAddress(self.dll, PCSTR(b"LoginIScsiTargetW\0".as_ptr()))
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LoginIScsiTargetW"))?;
            std::mem::transmute(p)
        };
        let iqn = wide(target_iqn);
        let portal = Self::portal(ip, port);
        let opts = IscsiLoginOptions {
            version: 0,
            information_specified: 0,
            login_flags: 0,
            auth_type: 0,
            header_digest: 0,
            data_digest: 0,
            maximum_connections: 1,
            default_time2_wait: 2,
            default_time2_retain: 0,
            username_length: 0,
            password_length: 0,
            username: std::ptr::null_mut(),
            password: std::ptr::null_mut(),
        };
        let rc = unsafe { add_fn(PCWSTR(iqn.as_ptr()), PCWSTR::null(), 0, 0, std::ptr::null(), &opts, &portal) };
        if rc != 0 && rc != ISDSC_TARGET_ALREADY_EXISTS {
            tracing::warn!(rc, "AddIScsiStaticTargetW returned non-zero");
        }
        let mut sid = IscsiUniqueSessionId::default();
        let mut cid = IscsiUniqueSessionId::default();
        let rc = unsafe {
            login_fn(
                PCWSTR(iqn.as_ptr()),
                0,
                PCWSTR::null(),
                0xFFFF_FFFF,
                &portal,
                0,
                std::ptr::null(),
                &opts,
                0,
                std::ptr::null(),
                0,
                &mut sid,
                &mut cid,
            )
        };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        Ok(sid)
    }

    /// Best-effort cleanup of any stale static target entry left behind after an unclean crash.
    pub fn remove_static_target(&self, target_iqn: &str) {
        unsafe {
            if let Some(f) = GetProcAddress(self.dll, PCSTR(b"RemoveIScsiStaticTargetW\0".as_ptr())) {
                let rem_fn: FnRemoveStaticTarget = std::mem::transmute(f);
                let iqn = wide(target_iqn);
                let _ = rem_fn(PCWSTR(iqn.as_ptr()));
            }
        }
    }

    /// Logs out the loopback iSCSI session and removes the static target.
    ///
    /// When `force` is `false` (user-initiated stop/reconfigure), returns an error if Windows reports
    /// `ISDSC_SESSION_BUSY` (open files on the cached drive) instead of tearing down underneath NTFS.
    /// When `force` is `true` (OS shutdown / SCM stop), retries briefly and proceeds with teardown.
    pub fn logout_and_remove(
        &self,
        target_iqn: &str,
        sid: &IscsiUniqueSessionId,
        force: bool,
    ) -> io::Result<()> {
        unsafe {
            if let Some(f) = GetProcAddress(self.dll, PCSTR(b"LogoutIScsiTarget\0".as_ptr())) {
                let logout_fn: FnLogoutTarget = std::mem::transmute(f);
                let attempts = if force { 6 } else { 3 };
                let mut last_rc = 0u32;
                for i in 0..attempts {
                    last_rc = logout_fn(sid);
                    if last_rc == 0 {
                        break;
                    }
                    if last_rc == ISDSC_SESSION_BUSY && i + 1 < attempts {
                        std::thread::sleep(Duration::from_millis(350));
                        continue;
                    }
                    break;
                }
                if last_rc == ISDSC_SESSION_BUSY && !force {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "the cached drive is currently in use by another program (ISDSC_SESSION_BUSY); close open files on it and try again",
                    ));
                }
                if last_rc != 0 {
                    tracing::warn!(rc = format_args!("{last_rc:#x}"), force, "LogoutIScsiTarget returned non-zero");
                }
            }
        }
        self.remove_static_target(target_iqn);
        Ok(())
    }
}

/// Best-effort static target cleanup (used on startup after a previous crash).
pub fn cleanup_stale_target(target_iqn: &str) {
    if let Ok(api) = MsIscsiApi::load() {
        api.remove_static_target(target_iqn);
    }
}

impl Drop for MsIscsiApi {
    fn drop(&mut self) {
        unsafe {
            let _ = FreeLibrary(self.dll);
        }
    }
}
