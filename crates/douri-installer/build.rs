use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=DOURI_PAYLOAD_ZIP");
    println!("cargo:rerun-if-changed=assets/douri.ico");
    println!("cargo:rerun-if-changed=assets/douri-installer.manifest");

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let dest_payload = out_dir.join("payload.zip");

    if let Ok(src) = env::var("DOURI_PAYLOAD_ZIP") {
        let src_path = PathBuf::from(src);
        if src_path.is_file() {
            println!("cargo:rerun-if-changed={}", src_path.display());
            fs::copy(&src_path, &dest_payload).expect("failed to copy payload.zip");
        }
    }

    // Default or fallback: write a valid empty zip archive (22 bytes) so compilation never fails
    if !dest_payload.exists() {
        const EMPTY_ZIP: [u8; 22] = [
            0x50, 0x4B, 0x05, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        fs::write(&dest_payload, EMPTY_ZIP).expect("failed to write empty fallback payload.zip");
    }

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let pkg_version = env!("CARGO_PKG_VERSION");
        let major: u64 = env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap_or(0);
        let minor: u64 = env!("CARGO_PKG_VERSION_MINOR").parse().unwrap_or(1);
        let patch: u64 = env!("CARGO_PKG_VERSION_PATCH").parse().unwrap_or(0);
        let packed_version = (major << 48) | (minor << 32) | (patch << 16);

        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/douri.ico")
            .set_manifest_file("assets/douri-installer.manifest")
            .set_version_info(winresource::VersionInfo::FILEVERSION, packed_version)
            .set_version_info(winresource::VersionInfo::PRODUCTVERSION, packed_version)
            .set("CompanyName", "triadwoozie")
            .set("ProductName", "Dōri Setup")
            .set(
                "FileDescription",
                "Dōri Digital Audio Workstation Setup",
            )
            .set("OriginalFilename", "douri-installer.exe")
            .set("InternalName", "douri-installer")
            .set("FileVersion", pkg_version)
            .set("ProductVersion", pkg_version)
            .set(
                "LegalCopyright",
                "Copyright (C) 2026 triadwoozie and Pro-Wave contributors (GPL-3.0-or-later)",
            );
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed Windows installer resources: {e}");
        }
    }
}
