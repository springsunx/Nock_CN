fn main() {
    println!("cargo:rerun-if-changed=app.ico");
    println!("cargo:rerun-if-changed=Cargo.toml");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("app.ico")
        .set("ProductName", "Nock Search")
        .set("FileDescription", "Nock Search Service")
        .set("OriginalFilename", "rs.exe")
        .compile()
        .expect("embed rs.exe version and icon");
}
