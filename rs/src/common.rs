// Shared by rs: drive discovery and the pipe client.
#![allow(dead_code)]
use std::io;
use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};

const DRIVE_FIXED: u32 = 3;

/// Named pipe a drive's service listens on.
pub fn pipe_name(d: char) -> String {
    format!("\\\\.\\pipe\\rs-search-{d}")
}

/// Letters of all mounted drives (no volume is touched).
pub fn drive_letters() -> Vec<char> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u32).filter(|i| mask & (1 << i) != 0).map(|i| (b'A' + i as u8) as char).collect()
}

/// Asks drive `d`'s service. None = no service for that drive (pipe missing).
pub fn ask(d: char, q: &str) -> Option<io::Result<String>> {
    crate::transport::ask(&pipe_name(d), q, || false)
}

/// Fixed (non-removable, non-network) drives formatted as NTFS: the ones the service can index.
pub fn fixed_ntfs_drives() -> Vec<char> {
    drive_letters()
        .into_iter()
        .filter(|d| {
            let root: Vec<u16> = format!("{d}:\\").encode_utf16().chain([0]).collect();
            let mut fs = [0u16; 16];
            let (ty, ok) = unsafe {
                let ty = GetDriveTypeW(root.as_ptr());
                let null = std::ptr::null_mut();
                (ty, GetVolumeInformationW(root.as_ptr(), null, 0, null as _, null as _, null as _, fs.as_mut_ptr(), 16))
            };
            ty == DRIVE_FIXED && ok != 0 && String::from_utf16_lossy(&fs).trim_end_matches('\0') == "NTFS"
        })
        .collect()
}
