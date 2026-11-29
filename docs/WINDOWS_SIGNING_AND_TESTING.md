# Windows Signing, Hardening, and Verification Guide

This document explains why unsigned Windows builds of `douri.exe` and `Dori-Setup-<version>-x86_64.exe` can trigger Microsoft Defender (`Trojan:Win32/Wacatac.*!ml`), SmartScreen, or Edge download warnings, what packaging hardening is in place, how to sign releases via SignPath, and how to test and submit false positives to Microsoft WDSI.

## 1. Root-Cause Audit of False-Positive Triggers

1. **Incomplete Win32 PE `VERSIONINFO` resources:**
   Previously, `crates/prowave-app/build.rs` and `crates/douri-installer/build.rs` only embedded `ProductName`, `FileDescription`, and an `.ico` icon. Missing `CompanyName`, `OriginalFilename`, `InternalName`, `FileVersion`, `ProductVersion`, `LegalCopyright`, and binary `FILEVERSION`/`PRODUCTVERSION` fields strongly correlate with low-reputation / ML heuristics.
2. **Missing Win32 Application Manifest (`asInvoker` + Compatibility GUIDs):**
   Without an embedded manifest declaring `<requestedExecutionLevel level="asInvoker" uiAccess="false"/>` and Windows 10/11 `<supportedOS>` GUIDs, Windows Installer Detection heuristics flag any binary named `*Setup*` or `*Installer*` for elevation/dropper behavior.
3. **Self-Extracting ZIP Payload in `.rdata`:**
   `douri-installer` embeds `payload.zip` via `include_bytes!`. Combined with missing publisher metadata and an unsigned PE header, high-entropy `.rdata` sections resemble self-extracting droppers to Defender ML.
4. **CRT Linkage and Graphics Backend Fallbacks:**
   Linking `vcruntime140` statically (`+crt-static` in `.cargo/config.toml`) avoids missing-DLL startup failures on clean Windows 10/11 machines, while enabling `DX12 | VULKAN | GL` (with `Dx12Compiler::Fxc`) in both `douri.exe` and `douri-installer.exe` prevents silent window-creation exits on systems without Vulkan or with buggy OpenGL drivers.
5. **Uninstaller Registration:**
   The installer registers `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Dori` pointing to `"<install_dir>\douri.exe" --uninstall`, and `douri.exe --uninstall` removes shortcuts, `.douri`/`.prowave` file associations, registry keys, and the install directory.

## 2. Local Windows Verification Commands

After building with `cargo xtask package-installers` (or `cargo build --release --bin douri`), verify PE metadata, hashes, and local Defender status in PowerShell:

```powershell
# 1. Inspect PE VersionInfo on both binaries
(Get-Item .\target\release\douri.exe).VersionInfo | Format-List ProductName,CompanyName,FileDescription,OriginalFilename,FileVersion,ProductVersion,LegalCopyright
(Get-Item .\dist\Dori-Setup-0.1.0-alpha.11-x86_64.exe).VersionInfo | Format-List ProductName,CompanyName,FileDescription,OriginalFilename,FileVersion,ProductVersion,LegalCopyright

# 2. Compute SHA-256 hashes for release notes and WDSI submissions
Get-FileHash .\target\release\douri.exe -Algorithm SHA256
Get-FileHash .\dist\Dori-Setup-0.1.0-alpha.11-x86_64.exe -Algorithm SHA256
Get-FileHash .\dist\Dori-0.1.0-alpha.11-win64-portable.zip -Algorithm SHA256

# 3. Run targeted Windows Defender scan and check detections
Start-MpScan -ScanType CustomScan -ScanPath "$PWD\target\release\douri.exe"
Start-MpScan -ScanType CustomScan -ScanPath "$PWD\dist\Dori-Setup-0.1.0-alpha.11-x86_64.exe"
Get-MpThreatDetection
```

If `sigcheck64.exe` (Sysinternals) is installed:

```powershell
sigcheck64.exe -m -a .\target\release\douri.exe
sigcheck64.exe -m -a .\dist\Dori-Setup-0.1.0-alpha.11-x86_64.exe
```

Verify that the printed manifest contains `<requestedExecutionLevel level="asInvoker" uiAccess="false"/>` and Windows 10/11 `<supportedOS>` entries.

## 3. Open-Source Authenticode Signing via SignPath

Unsigned executables will still show an "Unknown publisher" SmartScreen prompt until signed with a trusted Authenticode certificate (or until sufficient download reputation accrues).

For open-source projects, [SignPath.io](https://about.signpath.io/product/open-source) provides free Authenticode signing integrated with GitHub Actions:

1. Apply for a SignPath Foundation / Open Source account linked to `triadwoozie/douri` (requires OSI-approved license, e.g. `GPL-3.0-or-later`, and reproducible CI builds).
2. Configure a SignPath Project (`douri`) and Signing Policy (`release-signing`) restricted to the `release.yml` workflow on protected tags (`v*`).
3. In `.github/workflows/release.yml`, upload the unsigned Windows artifacts (`douri.exe`, `Dori-Setup-<version>-x86_64.exe`), trigger `signpath/github-action-submit-signing-request@v1` with `wait-for-completion: true`, and publish the signed artifacts (which include RFC 3161 timestamps from DigiCert/Sectigo).
4. Never commit `.pfx`, `.p12`, or signing tokens to the repository.

## 4. Microsoft WDSI False-Positive Submission

If Microsoft Defender or Edge SmartScreen flags a newly built release binary or installer:

1. Generate the exact SHA-256 hash (`Get-FileHash ... -Algorithm SHA256`) and note the detection name (e.g., `Trojan:Win32/Wacatac.B!ml`).
2. Submit the file at the [Microsoft Security Intelligence WDSI Portal](https://www.microsoft.com/en-us/wdsi/filesubmission):
   - Select **Software developer**.
   - Upload `douri.exe` or `Dori-Setup-<version>-x86_64.exe` (or the portable `.zip`).
   - Select **Incorrectly detected as malware/malicious** and include the repository URL (`https://github.com/triadwoozie/douri`), the exact SHA-256 hash, and the detection name.
3. Once Microsoft updates the cloud/definition intelligence, update local definitions before re-testing:

```powershell
Update-MpSignature
```
