//! Production disk online recovery and dual-mount safety checks.

use openwincache_engine::backend::windows_disk::{is_protected_system_disk, set_disk_offline};
use std::io;

pub fn prepare_physical_hdd(disk_number: u32) -> io::Result<()> {
    if is_protected_system_disk(disk_number)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("PhysicalDrive{disk_number} is protected (OS/boot/pagefile); refusing"),
        ));
    }
    set_disk_offline(disk_number, true)
}

pub fn restore_physical_hdd(disk_number: u32) -> io::Result<()> {
    set_disk_offline(disk_number, false)
}
