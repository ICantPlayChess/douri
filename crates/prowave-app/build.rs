//! Windows only: embeds the Dōri icon, complete PE VERSIONINFO metadata, and the
//! `asInvoker` + Windows 10/11 compatibility manifest in `douri.exe`.
fn main() {
    println!("cargo:rerun-if-changed=assets/douri.ico");
    println!("cargo:rerun-if-changed=assets/douri.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let pkg_version = env!("CARGO_PKG_VERSION");
    let major: u64 = env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap_or(0);
    let minor: u64 = env!("CARGO_PKG_VERSION_MINOR").parse().unwrap_or(1);
    let patch: u64 = env!("CARGO_PKG_VERSION_PATCH").parse().unwrap_or(0);
    let packed_version = (major << 48) | (minor << 32) | (patch << 16);

    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/douri.ico")
        .set_manifest_file("assets/douri.manifest")
        .set_version_info(winresource::VersionInfo::FILEVERSION, packed_version)
        .set_version_info(winresource::VersionInfo::PRODUCTVERSION, packed_version)
        .set("CompanyName", "triadwoozie")
        .set("ProductName", "Dōri")
        .set("FileDescription", "Dōri Digital Audio Workstation")
        .set("OriginalFilename", "douri.exe")
        .set("InternalName", "douri")
        .set("FileVersion", pkg_version)
        .set("ProductVersion", pkg_version)
        .set(
            "LegalCopyright",
            "Copyright (C) 2026 triadwoozie and Pro-Wave contributors (GPL-3.0-or-later)",
        );

    if let Err(e) = res.compile() {
        println!("cargo:warning=could not embed Windows resources: {e}");
    }
}
