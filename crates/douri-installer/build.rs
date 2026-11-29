use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=DOURI_PAYLOAD_ZIP");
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
        embed_installer_resources();
    }
}

/// The installer is a downloaded EXE with an `.ico` and nothing else, which is what a
/// self-extracting wrapper looks like to SmartScreen. Naming the publisher, the product and
/// the version, and declaring `asInvoker` (it writes only in the user's folders), is what
/// separates it from one (see `docs/WINDOWS_SIGNING_AND_TESTING.md`).
fn embed_installer_resources() {
    // Every user setting lives here, so the installer never asks for elevation.
    const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="io.github.triadwoozie.douri.setup" version="1.0.0.0" processorArchitecture="amd64"/>
  <description>Dori Setup</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
      <supportedOS Id="{1f676c76-80e1-4239-95bb-83d0f6d0da78}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">permonitorv2,permonitor</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>
"#;
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/douri.ico")
        .set("ProductName", "Dori Setup")
        .set("FileDescription", "Dori Setup")
        .set("CompanyName", "triadwoozie")
        .set("InternalName", "Dori-Setup")
        .set("OriginalFilename", "Dori-Setup.exe")
        .set("FileVersion", &version)
        .set("ProductVersion", &version)
        .set(
            "LegalCopyright",
            "Copyright (C) 2026 triadwoozie. License GPL-3.0-or-later.",
        )
        .set_manifest(MANIFEST);
    if let Err(e) = res.compile() {
        println!("cargo:warning=could not embed the Windows installer resources: {e}");
    }
}
