### Dōri v0.1.0-alpha.12

Welcome to Dōri (道理) v0.1.0-alpha.12, a pure-Rust cross-platform digital audio workstation.

#### Downloads & Release Packages

| Platform / Format | File |
| --- | --- |
| Windows x86_64 (Guided Installer) | `Dori-Setup-0.1.0-alpha.12-x86_64.exe` |
| Windows x86_64 (Portable ZIP) | `Dori-0.1.0-alpha.12-win64-portable.zip` |
| Linux x86_64 (Standalone AppImage Installer) | `Dori-Setup-0.1.0-alpha.12-x86_64.AppImage` |
| Linux x86_64 (Portable Tarball) | `Dori-0.1.0-alpha.12-linux-x86_64-portable.tar.gz` |
| Fedora / RHEL / openSUSE (RPM) | `dori-0.1.0-alpha.12-1.x86_64.rpm` |
| Checksums | `SHA256SUMS.txt` |

> **Windows SmartScreen Notice:** The Windows `.exe` binaries (`Dori-Setup-0.1.0-alpha.12-x86_64.exe` and `douri.exe`) are **not Authenticode-signed yet** (open-source code signing via SignPath is planned). Because they are unsigned, Windows SmartScreen may show *"Windows protected your PC"* on first launch — this is expected for new unsigned releases and is safe to bypass by clicking **More info** -> **Run anyway**. Both executables embed full publisher metadata (`VERSIONINFO`), an `asInvoker` manifest (no admin elevation), and static CRT linkage (`docs/WINDOWS_SIGNING_AND_TESTING.md`).

## What's new in 0.1.0-alpha.12

### DSP & Effects
- **Vortex Pulse**: Ported the Vortex Pulse compression sustainer DSP (`vortex_pulse.rs`), golden test suite, and custom pedal faceplate (`vortex_ui.rs`).
- **Hornet Compressor**: Ported the Hornet FET-style peak compressor (`FxKind::FetComp`) and custom faceplate (`hornet_ui.rs`).

### Time, Pitch & Timeline
- **Tideway Vocoder & Keep Formants**: Wired the Tideway phase-locked vocoder (`prowave-stretch`) to Flex Polyphonic and Flex Pitch with a `Keep Formants` toggle.
- **Adaptive Ruler**: The timeline ruler dynamically numbers bars, beats, divisions, and 16ths as you zoom (`ruler_marks.rs`).

### Windows Packaging & Startup Hardening
- Embedded complete `VERSIONINFO` (`CompanyName`, `ProductName`, `FileDescription`, `OriginalFilename`, `LegalCopyright`, packed version), `asInvoker` application manifest, Windows 10/11 `supportedOS` GUIDs, `permonitorv2` DPI awareness, and icon in both `douri.exe` and `Dori-Setup.exe`.
- Configured x86-64 baseline and static CRT (`+crt-static`) for Windows builds so no external VC++ redistributable is required.
- Added `AttachConsole(ATTACH_PARENT_PROCESS)` for CLI flags (`--version`, `--report`, `--help`), explicit `.with_visible(true)` viewport creation, and off-screen / `-32000` minimized coordinate clamping (`window_place.rs`).
- Updated `Settings > Apps` uninstall metadata to derive `DisplayVersion` from `CARGO_PKG_VERSION` and added `docs/WINDOWS_SIGNING_AND_TESTING.md`.

### UI & Project Hygiene
- Restored dark widget `bg_fill` in `theme.rs` so checkboxes (`Use musical grid`) and radio buttons (`Major` / `Minor`) render with crisp white-on-dark contrast in the Project Chooser and across the DAW.
- Added `.github/copilot-instructions.md` documenting architecture, `#![forbid(alloc)]`, and 20-locale guardrails.

Licensed under the GNU General Public License v3 or later.
