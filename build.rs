//! Embeds the app icon and file details into nock.exe so Explorer, the taskbar
//! and the "Details" tab show Nock instead of the generic Windows icon.

fn main() {
    println!("cargo:rerun-if-changed=assets/notch.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    #[cfg(windows)]
    windows_icon();
}

#[cfg(windows)]
fn windows_icon() {
    use winresource::VersionInfo;

    // The Cargo package version identifies the upstream base for update checks.
    const NOCK_CN_VERSION: (u16, u16, u16) = (6, 2, 3);
    let (major, minor, patch) = NOCK_CN_VERSION;
    let version = format!("{major}.{minor}.{patch}");
    let version_info = (u64::from(major) << 48) | (u64::from(minor) << 32) | (u64::from(patch) << 16);
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/notch.ico");
    res.set("ProductName", "Nock");
    res.set("FileVersion", &version);
    res.set("ProductVersion", &version);
    res.set_version_info(VersionInfo::FILEVERSION, version_info);
    res.set_version_info(VersionInfo::PRODUCTVERSION, version_info);
    res.set("FileDescription", "Nock - Windows 刘海面板和顶部栏");
    res.set("OriginalFilename", "nock.exe");
    res.set("LegalCopyright", "Copyright (c) 2026 Akhilesh Varute. MIT License.");
    if let Err(e) = res.compile() {
        // keep building without an icon rather than failing (for example without the Windows SDK)
        println!("cargo:warning=could not embed the exe icon: {e}");
    }
}
