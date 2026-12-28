//! Windows KM-TEST Loopback Adapter (`*MSLOOP`) & network-readiness helpers for `MSiSCSI`.
//!
//! Why this exists:
//! Microsoft's kernel iSCSI initiator (`msiscsi.sys`) initializes an unsignaled notification event
//! (`gNICInterfaceEnabledEvent`) at boot and waits on it **indefinitely** (`Timeout = NULL`) at
//! the start of `iSpProcessLoginToTarget` — even for local `127.0.0.1` loopback logins — until
//! Windows TDI fires `AddAddressHandlerV2` for at least one non-loopback NDIS interface.
//!
//! On PCs that boot with Wi-Fi disconnected (and no Ethernet / virtual NICs), that event never
//! fires until the user connects to a network, wedging `LoginIScsiTargetW` indefinitely.
//!
//! Installing Windows' built-in Microsoft KM-TEST Loopback Adapter (`%SystemRoot%\INF\netloop.inf`,
//! hardware ID `*MSLOOP`) configured as an internal endpoint (`*NdisDeviceType = 1`, static
//! non-routed link-local IP `169.254.254.254/30`, no gateway, metric 9999) satisfies `msiscsi.sys`
//! immediately on every boot with zero internet/Wi-Fi dependency and zero NLA/firewall disruption.

use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Friendly name set on the Device Manager devnode (`SPDRP_FRIENDLYNAME`).
pub const OWC_LOOPBACK_FRIENDLY_NAME: &str = "OpenWinCache Local Loopback";
/// Network Connections (`ncpa.cpl`) display name.
pub const OWC_LOOPBACK_CONN_NAME: &str = "OpenWinCache Loopback";
/// Driver-key `REG_DWORD` value marking ownership so uninstall removes only our own adapter.
pub const OWC_LOOPBACK_OWNER_VALUE: &str = "OpenWinCacheOwned";
/// Built-in Windows hardware ID for the Microsoft KM-TEST Loopback Adapter (`netloop.inf`).
pub const MSLOOP_HARDWARE_ID: &str = "*MSLOOP";
/// Static non-routed link-local IPv4 address (top `/30` of RFC 3927 `169.254.0.0/16`, no gateway).
pub const OWC_LOOPBACK_IP: &str = "169.254.254.254";
pub const OWC_LOOPBACK_MASK: &str = "255.255.255.252";
pub const OWC_LOOPBACK_METRIC: u32 = 9999;

/// Outcome of `ensure_loopback_adapter()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopbackEnsureOutcome {
    /// Our tagged KM-TEST adapter was already installed (re-enabled/configured if needed).
    AlreadyPresent,
    /// A new OpenWinCache KM-TEST adapter was installed and configured.
    Installed,
}

/// Returns `true` if `addr` is an IPv4 address that satisfies `msiscsi.sys!iSpNotifyInterfaceArrival`
/// (i.e. non-unspecified, non-loopback `127.0.0.0/8`).
pub fn is_usable_ipv4(octets: [u8; 4]) -> bool {
    octets != [0, 0, 0, 0] && octets[0] != 127
}

/// Returns `true` if `addr` is an IPv6 address that satisfies `msiscsi.sys!iSpNotifyInterfaceArrival`
/// (i.e. non-unspecified `::`, non-loopback `::1`). Link-local `fe80::` is accepted by TDI.
pub fn is_usable_ipv6(octets: [u8; 16]) -> bool {
    let unspecified = [0u8; 16];
    let mut loopback = [0u8; 16];
    loopback[15] = 1;
    octets != unspecified && octets != loopback
}

/// Encodes strings as a Windows `REG_MULTI_SZ` UTF-16 buffer (each string NUL-terminated, plus a
/// trailing NUL). An empty slice produces `[0, 0]`.
pub fn encode_multi_sz(items: &[&str]) -> Vec<u16> {
    let mut out = Vec::new();
    if items.is_empty() {
        out.push(0);
        out.push(0);
        return out;
    }
    for s in items {
        out.extend(s.encode_utf16());
        out.push(0);
    }
    out.push(0);
    out
}

/// Returns `true` if a `REG_MULTI_SZ` UTF-16 hardware ID list contains `*MSLOOP` (case-insensitive).
pub fn multi_sz_has_msloop(buf: &[u16]) -> bool {
    for part in buf.split(|&u| u == 0) {
        if part.is_empty() {
            continue;
        }
        if String::from_utf16_lossy(part).eq_ignore_ascii_case(MSLOOP_HARDWARE_ID) {
            return true;
        }
    }
    false
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn netloop_inf_path() -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("INF").join("netloop.inf")
}

#[cfg(windows)]
mod win {
    use super::*;
    use windows::core::{GUID, PCSTR, PCWSTR};
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiCallClassInstaller, SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoW,
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
        SetupDiGetDeviceRegistryPropertyW, SetupDiOpenDevRegKey, SetupDiSetClassInstallParamsW,
        SetupDiSetDeviceRegistryPropertyW, DICD_GENERATE_ID, DICS_ENABLE, DICS_FLAG_CONFIGSPECIFIC,
        DICS_FLAG_GLOBAL, DICS_PROPCHANGE, DIF_PROPERTYCHANGE, DIF_REGISTERDEVICE, DIF_REMOVE,
        DIGCF_PRESENT, DIREG_DRV, HDEVINFO, SETUP_DI_GET_CLASS_DEVS_FLAGS, SPDRP_FRIENDLYNAME,
        SPDRP_HARDWAREID, SP_CLASSINSTALL_HEADER, SP_DEVINFO_DATA, SP_PROPCHANGE_PARAMS,
    };
    use windows::Win32::Foundation::{
        ERROR_BUFFER_OVERFLOW, ERROR_NO_MORE_ITEMS, FreeLibrary, HWND, NO_ERROR,
    };
    use windows::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
        GAA_FLAG_SKIP_FRIENDLY_NAME, GAA_FLAG_SKIP_MULTICAST, IF_TYPE_SOFTWARE_LOOPBACK,
        IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{
        IpDadStateDeprecated, IpDadStatePreferred, AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN,
        SOCKADDR_IN6,
    };
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WRITE, REG_DWORD, REG_MULTI_SZ,
        REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
    };

    /// `GUID_DEVCLASS_NET`: `{4d36e972-e325-11ce-bfc1-08002be10318}`
    const GUID_DEVCLASS_NET: GUID = GUID::from_u128(0x4d36e972_e325_11ce_bfc1_08002be10318);
    const INSTALLFLAG_FORCE: u32 = 0x0000_0001;

    type FnUpdateDriverForPlugAndPlayDevicesW = unsafe extern "system" fn(
        hwnd_parent: HWND,
        hardware_id: PCWSTR,
        full_inf_path: PCWSTR,
        install_flags: u32,
        b_reboot_required: *mut i32,
    ) -> i32;

    struct DevInfoSet(HDEVINFO);
    impl Drop for DevInfoSet {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = SetupDiDestroyDeviceInfoList(self.0);
                }
            }
        }
    }

    struct RegKeyGuard(HKEY);
    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = RegCloseKey(self.0);
                }
            }
        }
    }

    fn last_err(ctx: &str) -> io::Error {
        let e = io::Error::last_os_error();
        io::Error::new(e.kind(), format!("{ctx}: {e}"))
    }

    fn u16_as_bytes(slice: &[u16]) -> &[u8] {
        unsafe { std::slice::from_raw_parts(slice.as_ptr() as *const u8, slice.len() * 2) }
    }

    fn reg_set_dword(key: HKEY, name: &str, val: u32) -> io::Result<()> {
        let w = wide(name);
        let bytes = val.to_le_bytes();
        let rc = unsafe { RegSetValueExW(key, PCWSTR(w.as_ptr()), 0, REG_DWORD, Some(&bytes)) };
        if rc.0 != 0 {
            return Err(io::Error::from_raw_os_error(rc.0 as i32));
        }
        Ok(())
    }

    fn reg_set_sz(key: HKEY, name: &str, val: &str) -> io::Result<()> {
        let w = wide(name);
        let data = wide(val);
        let rc =
            unsafe { RegSetValueExW(key, PCWSTR(w.as_ptr()), 0, REG_SZ, Some(u16_as_bytes(&data))) };
        if rc.0 != 0 {
            return Err(io::Error::from_raw_os_error(rc.0 as i32));
        }
        Ok(())
    }

    fn reg_set_multi_sz(key: HKEY, name: &str, items: &[&str]) -> io::Result<()> {
        let w = wide(name);
        let data = encode_multi_sz(items);
        let rc = unsafe {
            RegSetValueExW(key, PCWSTR(w.as_ptr()), 0, REG_MULTI_SZ, Some(u16_as_bytes(&data)))
        };
        if rc.0 != 0 {
            return Err(io::Error::from_raw_os_error(rc.0 as i32));
        }
        Ok(())
    }

    fn reg_get_dword(key: HKEY, name: &str) -> Option<u32> {
        let w = wide(name);
        let mut val = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut ty = REG_VALUE_TYPE::default();
        let rc = unsafe {
            RegQueryValueExW(
                key,
                PCWSTR(w.as_ptr()),
                None,
                Some(&mut ty),
                Some(&mut val as *mut u32 as *mut u8),
                Some(&mut size),
            )
        };
        (rc.0 == 0 && ty == REG_DWORD && size == 4).then_some(val)
    }

    fn reg_get_sz(key: HKEY, name: &str) -> Option<String> {
        let w = wide(name);
        let mut size = 0u32;
        let mut ty = REG_VALUE_TYPE::default();
        let rc = unsafe {
            RegQueryValueExW(key, PCWSTR(w.as_ptr()), None, Some(&mut ty), None, Some(&mut size))
        };
        if rc.0 != 0 || ty != REG_SZ || size < 2 {
            return None;
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        let mut actual = (buf.len() * 2) as u32;
        let rc = unsafe {
            RegQueryValueExW(
                key,
                PCWSTR(w.as_ptr()),
                None,
                Some(&mut ty),
                Some(buf.as_mut_ptr() as *mut u8),
                Some(&mut actual),
            )
        };
        if rc.0 != 0 {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }

    fn get_dev_prop_u16(
        hdev: HDEVINFO,
        dev_info: &SP_DEVINFO_DATA,
        prop: windows::Win32::Devices::DeviceAndDriverInstallation::SETUP_DI_REGISTRY_PROPERTY,
    ) -> Option<Vec<u16>> {
        let mut req = 0u32;
        let _ = unsafe { SetupDiGetDeviceRegistryPropertyW(hdev, dev_info, prop, None, None, Some(&mut req)) };
        if req < 2 {
            return None;
        }
        let mut buf = vec![0u16; (req as usize).div_ceil(2)];
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, buf.len() * 2)
        };
        unsafe {
            SetupDiGetDeviceRegistryPropertyW(hdev, dev_info, prop, None, Some(bytes), None).ok()?;
        }
        Some(buf)
    }

    fn is_owc_loopback_device(hdev: HDEVINFO, dev_info: &SP_DEVINFO_DATA) -> bool {
        // Primary check: explicit ownership flag in the adapter's driver registry key.
        if let Ok(key) = unsafe {
            SetupDiOpenDevRegKey(hdev, dev_info, DICS_FLAG_GLOBAL.0, 0, DIREG_DRV, KEY_READ.0)
        } {
            let guard = RegKeyGuard(key);
            if reg_get_dword(guard.0, OWC_LOOPBACK_OWNER_VALUE) == Some(1) {
                return true;
            }
        }
        // Fallback: matches BOTH our exact friendly name AND `*MSLOOP` hardware ID.
        let friendly_matches = get_dev_prop_u16(hdev, dev_info, SPDRP_FRIENDLYNAME)
            .map(|b| {
                let len = b.iter().position(|&c| c == 0).unwrap_or(b.len());
                String::from_utf16_lossy(&b[..len])
            })
            .is_some_and(|s| s.eq_ignore_ascii_case(OWC_LOOPBACK_FRIENDLY_NAME));
        if !friendly_matches {
            return false;
        }
        get_dev_prop_u16(hdev, dev_info, SPDRP_HARDWAREID)
            .is_some_and(|b| multi_sz_has_msloop(&b))
    }

    fn prop_change(hdev: HDEVINFO, dev_info: &SP_DEVINFO_DATA, state_change: u32) -> io::Result<()> {
        let params = SP_PROPCHANGE_PARAMS {
            ClassInstallHeader: SP_CLASSINSTALL_HEADER {
                cbSize: std::mem::size_of::<SP_CLASSINSTALL_HEADER>() as u32,
                InstallFunction: DIF_PROPERTYCHANGE,
            },
            StateChange: windows::Win32::Devices::DeviceAndDriverInstallation::SETUP_DI_STATE_CHANGE(
                state_change,
            ),
            Scope: DICS_FLAG_CONFIGSPECIFIC,
            HwProfile: 0,
        };
        unsafe {
            SetupDiSetClassInstallParamsW(
                hdev,
                Some(dev_info),
                Some(&params.ClassInstallHeader),
                std::mem::size_of::<SP_PROPCHANGE_PARAMS>() as u32,
            )
            .map_err(|e| io::Error::other(format!("SetupDiSetClassInstallParamsW: {e}")))?;
            SetupDiCallClassInstaller(DIF_PROPERTYCHANGE, hdev, Some(dev_info))
                .map_err(|e| io::Error::other(format!("SetupDiCallClassInstaller(PROPCHANGE): {e}")))?;
        }
        Ok(())
    }

    /// Configures friendly name, ownership marker, `*NdisDeviceType = 1` (endpoint — suppresses
    /// Windows NLA "Unidentified Network" prompts and tray warning icon), connection label, and
    /// instant static non-routed IPv4 (`169.254.254.254/30`, no gateway, metric 9999).
    fn configure_adapter_settings(hdev: HDEVINFO, dev_info: &mut SP_DEVINFO_DATA) -> io::Result<()> {
        let friendly = wide(OWC_LOOPBACK_FRIENDLY_NAME);
        let _ = unsafe {
            SetupDiSetDeviceRegistryPropertyW(
                hdev,
                dev_info,
                SPDRP_FRIENDLYNAME,
                Some(u16_as_bytes(&friendly)),
            )
        };

        let drv_key = unsafe {
            SetupDiOpenDevRegKey(
                hdev,
                dev_info,
                DICS_FLAG_GLOBAL.0,
                0,
                DIREG_DRV,
                (KEY_READ | KEY_WRITE).0,
            )
        }
        .map_err(|e| io::Error::other(format!("SetupDiOpenDevRegKey: {e}")))?;
        let drv_guard = RegKeyGuard(drv_key);

        let needs_restart = reg_get_dword(drv_guard.0, "*NdisDeviceType") != Some(1)
            || reg_get_dword(drv_guard.0, OWC_LOOPBACK_OWNER_VALUE) != Some(1);

        reg_set_dword(drv_guard.0, OWC_LOOPBACK_OWNER_VALUE, 1)?;
        // NDIS_DEVICE_TYPE_ENDPOINT (1): marks adapter as local/endpoint so Windows NLA does not
        // treat it as an unidentified LAN or trigger Firewall network-location prompts.
        reg_set_dword(drv_guard.0, "*NdisDeviceType", 1)?;

        let mut tcpip_changed = false;
        let mut net_cfg_guid = reg_get_sz(drv_guard.0, "NetCfgInstanceId");
        if net_cfg_guid.is_none() {
            // Fresh driver installation can populate NetCfgInstanceId asynchronously.
            let deadline = Instant::now() + Duration::from_secs(2);
            while net_cfg_guid.is_none() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
                net_cfg_guid = reg_get_sz(drv_guard.0, "NetCfgInstanceId");
            }
        }
        if let Some(guid) = net_cfg_guid {
            // Set user-visible adapter name in Network Connections (`ncpa.cpl`).
            let conn_sub = wide(&format!(
                r"SYSTEM\CurrentControlSet\Control\Network\{{4D36E972-E325-11CE-BFC1-08002BE10318}}\{guid}\Connection"
            ));
            let mut conn_key = HKEY::default();
            if unsafe {
                RegOpenKeyExW(
                    HKEY_LOCAL_MACHINE,
                    PCWSTR(conn_sub.as_ptr()),
                    0,
                    KEY_SET_VALUE,
                    &mut conn_key,
                )
            }
            .0 == 0
            {
                let cg = RegKeyGuard(conn_key);
                let _ = reg_set_sz(cg.0, "Name", OWC_LOOPBACK_CONN_NAME);
            }

            // Assign a static link-local IP so the interface comes up immediately on boot without
            // waiting 15-60s for DHCP to time out to APIPA.
            let iface_sub = wide(&format!(
                r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\{guid}"
            ));
            let mut iface_key = HKEY::default();
            if unsafe {
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    PCWSTR(iface_sub.as_ptr()),
                    0,
                    PCWSTR::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_READ | KEY_WRITE,
                    None,
                    &mut iface_key,
                    None,
                )
            }
            .0 == 0
            {
                let ig = RegKeyGuard(iface_key);
                if reg_get_dword(ig.0, "EnableDHCP") != Some(0) {
                    tcpip_changed = true;
                }
                let _ = reg_set_dword(ig.0, "EnableDHCP", 0);
                let _ = reg_set_multi_sz(ig.0, "IPAddress", &[OWC_LOOPBACK_IP]);
                let _ = reg_set_multi_sz(ig.0, "SubnetMask", &[OWC_LOOPBACK_MASK]);
                let _ = reg_set_multi_sz(ig.0, "DefaultGateway", &[]);
                let _ = reg_set_dword(ig.0, "InterfaceMetric", OWC_LOOPBACK_METRIC);
            }
        }

        drop(drv_guard);
        if needs_restart || tcpip_changed {
            let _ = prop_change(hdev, dev_info, DICS_PROPCHANGE.0);
        }
        Ok(())
    }

    /// Returns `true` if at least one operational non-loopback network adapter currently holds a
    /// usable IPv4 or IPv6 unicast address (the condition that signals `msiscsi.sys`'s
    /// `gNICInterfaceEnabledEvent`). Read-only; safe to call anywhere.
    pub fn has_non_loopback_unicast_ip() -> bool {
        let flags = GAA_FLAG_SKIP_ANYCAST
            | GAA_FLAG_SKIP_MULTICAST
            | GAA_FLAG_SKIP_DNS_SERVER
            | GAA_FLAG_SKIP_FRIENDLY_NAME;
        let mut size = 16 * 1024u32;
        let mut buf: Vec<u8>;
        loop {
            buf = vec![0u8; size as usize];
            let rc = unsafe {
                GetAdaptersAddresses(
                    AF_UNSPEC.0 as u32,
                    flags,
                    None,
                    Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
                    &mut size,
                )
            };
            if rc == ERROR_BUFFER_OVERFLOW.0 && size <= 4 * 1024 * 1024 {
                continue;
            }
            if rc != NO_ERROR.0 {
                return false;
            }
            break;
        }

        let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !cur.is_null() {
            let adapter = unsafe { &*cur };
            if adapter.IfType != IF_TYPE_SOFTWARE_LOOPBACK && adapter.OperStatus == IfOperStatusUp {
                let mut uni = adapter.FirstUnicastAddress;
                while !uni.is_null() {
                    let u = unsafe { &*uni };
                    let dad_ok =
                        u.DadState == IpDadStatePreferred || u.DadState == IpDadStateDeprecated;
                    let sa = u.Address.lpSockaddr;
                    if dad_ok && !sa.is_null() {
                        let family = unsafe { (*sa).sa_family };
                        if family == AF_INET {
                            let v4 = unsafe { &*(sa as *const SOCKADDR_IN) };
                            let octets = unsafe { v4.sin_addr.S_un.S_addr }.to_ne_bytes();
                            if is_usable_ipv4(octets) {
                                return true;
                            }
                        } else if family == AF_INET6 {
                            let v6 = unsafe { &*(sa as *const SOCKADDR_IN6) };
                            let octets = unsafe { v6.sin6_addr.u.Byte };
                            if is_usable_ipv6(octets) {
                                return true;
                            }
                        }
                    }
                    uni = u.Next;
                }
            }
            cur = adapter.Next;
        }
        false
    }

    /// Returns `true` if OpenWinCache's tagged KM-TEST Loopback Adapter is currently present.
    /// Read-only; safe to call anywhere.
    pub fn has_owc_loopback_adapter() -> bool {
        let Ok(hdev) =
            (unsafe { SetupDiGetClassDevsW(Some(&GUID_DEVCLASS_NET), None, None, DIGCF_PRESENT) })
        else {
            return false;
        };
        let _guard = DevInfoSet(hdev);
        let mut idx = 0u32;
        loop {
            let mut dev_info = SP_DEVINFO_DATA {
                cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if unsafe { SetupDiEnumDeviceInfo(hdev, idx, &mut dev_info) }.is_err() {
                break;
            }
            if is_owc_loopback_device(hdev, &dev_info) {
                return true;
            }
            idx += 1;
        }
        false
    }

    /// Ensures OpenWinCache's tagged Microsoft KM-TEST Loopback Adapter (`*MSLOOP`) is installed,
    /// enabled, and configured as a silent local endpoint. Requires administrator / SYSTEM rights.
    pub fn ensure_loopback_adapter() -> io::Result<LoopbackEnsureOutcome> {
        // 1. Reuse an existing OpenWinCache-owned loopback adapter if already present.
        if let Ok(hdev) =
            unsafe { SetupDiGetClassDevsW(Some(&GUID_DEVCLASS_NET), None, None, DIGCF_PRESENT) }
        {
            let _guard = DevInfoSet(hdev);
            let mut idx = 0u32;
            loop {
                let mut dev_info = SP_DEVINFO_DATA {
                    cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                    ..Default::default()
                };
                if unsafe { SetupDiEnumDeviceInfo(hdev, idx, &mut dev_info) }.is_err() {
                    break;
                }
                if is_owc_loopback_device(hdev, &dev_info) {
                    let _ = prop_change(hdev, &dev_info, DICS_ENABLE.0);
                    configure_adapter_settings(hdev, &mut dev_info)?;
                    wait_for_non_loopback_ip(Duration::from_secs(5));
                    return Ok(LoopbackEnsureOutcome::AlreadyPresent);
                }
                idx += 1;
            }
        }

        // 2. Verify built-in Windows `netloop.inf` exists before creating a devnode.
        let inf_path = netloop_inf_path();
        if !inf_path.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("Windows KM-TEST Loopback INF not found at {}", inf_path.display()),
            ));
        }

        // Load `newdev.dll!UpdateDriverForPlugAndPlayDevicesW` dynamically (works on MSVC & MinGW).
        let newdev_name = wide("newdev.dll");
        let newdev = unsafe { LoadLibraryW(PCWSTR(newdev_name.as_ptr())) }
            .map_err(|e| io::Error::other(format!("LoadLibraryW(newdev.dll): {e}")))?;
        let update_fn: FnUpdateDriverForPlugAndPlayDevicesW = unsafe {
            match GetProcAddress(newdev, PCSTR(b"UpdateDriverForPlugAndPlayDevicesW\0".as_ptr())) {
                Some(p) => std::mem::transmute(p),
                None => {
                    let _ = FreeLibrary(newdev);
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "UpdateDriverForPlugAndPlayDevicesW not found in newdev.dll",
                    ));
                }
            }
        };

        // 3. Create & register the root-enumerated `*MSLOOP` devnode (standard `devcon install`).
        let hdev = unsafe { SetupDiCreateDeviceInfoList(Some(&GUID_DEVCLASS_NET), None) }
            .map_err(|e| io::Error::other(format!("SetupDiCreateDeviceInfoList: {e}")))?;
        let _dev_guard = DevInfoSet(hdev);

        let class_name = wide("Net");
        let friendly = wide(OWC_LOOPBACK_FRIENDLY_NAME);
        let mut dev_info = SP_DEVINFO_DATA {
            cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        unsafe {
            SetupDiCreateDeviceInfoW(
                hdev,
                PCWSTR(class_name.as_ptr()),
                &GUID_DEVCLASS_NET,
                PCWSTR(friendly.as_ptr()),
                None,
                DICD_GENERATE_ID,
                Some(&mut dev_info),
            )
            .map_err(|e| io::Error::other(format!("SetupDiCreateDeviceInfoW: {e}")))?;
        }

        let hwid_multi = encode_multi_sz(&[MSLOOP_HARDWARE_ID]);
        if let Err(e) = unsafe {
            SetupDiSetDeviceRegistryPropertyW(
                hdev,
                &mut dev_info,
                SPDRP_HARDWAREID,
                Some(u16_as_bytes(&hwid_multi)),
            )
        } {
            let _ = unsafe { FreeLibrary(newdev) };
            return Err(io::Error::other(format!("SetupDiSetDeviceRegistryPropertyW(HWID): {e}")));
        }

        if let Err(e) =
            unsafe { SetupDiCallClassInstaller(DIF_REGISTERDEVICE, hdev, Some(&dev_info)) }
        {
            let _ = unsafe { FreeLibrary(newdev) };
            return Err(io::Error::other(format!("SetupDiCallClassInstaller(REGISTER): {e}")));
        }

        let hwid_w = wide(MSLOOP_HARDWARE_ID);
        let inf_w = wide(&inf_path.to_string_lossy());
        let mut reboot_required: i32 = 0;
        let ok = unsafe {
            update_fn(
                HWND::default(),
                PCWSTR(hwid_w.as_ptr()),
                PCWSTR(inf_w.as_ptr()),
                INSTALLFLAG_FORCE,
                &mut reboot_required,
            )
        };
        let _ = unsafe { FreeLibrary(newdev) };
        if ok == 0 {
            let err = last_err("UpdateDriverForPlugAndPlayDevicesW(*MSLOOP)");
            // Clean up the unregistered/uninstalled devnode so Device Manager stays spotless.
            let _ = unsafe { SetupDiCallClassInstaller(DIF_REMOVE, hdev, Some(&dev_info)) };
            return Err(err);
        }

        // 4. Tag ownership, mark as NDIS endpoint, and assign instant static link-local IP.
        configure_adapter_settings(hdev, &mut dev_info)?;
        wait_for_non_loopback_ip(Duration::from_secs(6));
        Ok(LoopbackEnsureOutcome::Installed)
    }

    /// Removes ONLY network adapter(s) owned by OpenWinCache (`OpenWinCacheOwned = 1`).
    /// Returns the number of adapters removed. Requires administrator / SYSTEM rights.
    pub fn remove_loopback_adapter() -> io::Result<u32> {
        let hdev = unsafe {
            SetupDiGetClassDevsW(
                Some(&GUID_DEVCLASS_NET),
                None,
                None,
                SETUP_DI_GET_CLASS_DEVS_FLAGS(0),
            )
        }
        .map_err(|e| io::Error::other(format!("SetupDiGetClassDevsW: {e}")))?;
        let _guard = DevInfoSet(hdev);

        let mut removed = 0u32;
        let mut idx = 0u32;
        loop {
            let mut dev_info = SP_DEVINFO_DATA {
                cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if let Err(e) = unsafe { SetupDiEnumDeviceInfo(hdev, idx, &mut dev_info) } {
                if e.code() == ERROR_NO_MORE_ITEMS.to_hresult() {
                    break;
                }
                break;
            }
            if is_owc_loopback_device(hdev, &dev_info) {
                unsafe {
                    SetupDiCallClassInstaller(DIF_REMOVE, hdev, Some(&dev_info))
                        .map_err(|e| io::Error::other(format!("SetupDiCallClassInstaller(REMOVE): {e}")))?;
                }
                removed += 1;
            }
            idx += 1;
        }
        Ok(removed)
    }

    fn wait_for_non_loopback_ip(timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while !has_non_loopback_unicast_ip() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(150));
        }
    }
}

#[cfg(windows)]
pub use win::{
    ensure_loopback_adapter, has_non_loopback_unicast_ip, has_owc_loopback_adapter,
    remove_loopback_adapter,
};

#[cfg(not(windows))]
pub fn has_non_loopback_unicast_ip() -> bool {
    true
}

#[cfg(not(windows))]
pub fn has_owc_loopback_adapter() -> bool {
    false
}

#[cfg(not(windows))]
pub fn ensure_loopback_adapter() -> io::Result<LoopbackEnsureOutcome> {
    Ok(LoopbackEnsureOutcome::AlreadyPresent)
}

#[cfg(not(windows))]
pub fn remove_loopback_adapter() -> io::Result<u32> {
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usable_ip_filters_unspecified_and_loopback() {
        assert!(!is_usable_ipv4([0, 0, 0, 0]));
        assert!(!is_usable_ipv4([127, 0, 0, 1]));
        assert!(!is_usable_ipv4([127, 255, 255, 254]));
        assert!(is_usable_ipv4([169, 254, 254, 254]));
        assert!(is_usable_ipv4([192, 168, 1, 10]));
        assert!(is_usable_ipv4([10, 0, 0, 2]));

        assert!(!is_usable_ipv6([0; 16]));
        let mut lo6 = [0u8; 16];
        lo6[15] = 1;
        assert!(!is_usable_ipv6(lo6));
        let mut ll6 = [0u8; 16];
        ll6[0] = 0xfe;
        ll6[1] = 0x80;
        ll6[15] = 1;
        assert!(is_usable_ipv6(ll6));
    }

    #[test]
    fn multi_sz_encoding_and_msloop_matching() {
        assert_eq!(encode_multi_sz(&[]), vec![0, 0]);
        let enc = encode_multi_sz(&["*MSLOOP"]);
        assert!(enc.ends_with(&[0, 0]));
        assert!(multi_sz_has_msloop(&enc));

        let mixed = encode_multi_sz(&["ROOT\\NET", "*msloop", "OTHER"]);
        assert!(multi_sz_has_msloop(&mixed));

        let other = encode_multi_sz(&["PCI\\VEN_8086&DEV_1234"]);
        assert!(!multi_sz_has_msloop(&other));
    }

    #[test]
    fn read_only_network_queries_do_not_panic_or_mutate() {
        let _ = has_non_loopback_unicast_ip();
        let _ = has_owc_loopback_adapter();
    }
}
