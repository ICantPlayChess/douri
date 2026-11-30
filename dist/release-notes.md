### Dōri v0.1.0-alpha.13

Welcome to Dōri (道理) v0.1.0-alpha.13, a pure-Rust cross-platform digital audio workstation.

**Alpha release:** Expect bugs and back up your projects before opening them in this version.

#### Downloads & Release Packages

| Platform / Format | File |
| --- | --- |
| Windows x86_64 (Guided Installer) | `Dori-Setup-0.1.0-alpha.13-x86_64.exe` |
| Windows x86_64 (Portable ZIP) | `Dori-0.1.0-alpha.13-win64-portable.zip` |
| Linux x86_64 (Standalone AppImage Installer) | `Dori-Setup-0.1.0-alpha.13-x86_64.AppImage` |
| Linux x86_64 (Portable Tarball) | `Dori-0.1.0-alpha.13-linux-x86_64-portable.tar.gz` |
| Fedora / RHEL / openSUSE (RPM) | `dori-0.1.0-alpha.13-1.x86_64.rpm` |
| Checksums | `SHA256SUMS.txt` |

> **Windows SmartScreen notice:** `Dori-Setup.exe` and `douri.exe` are not Authenticode-signed. Both include publisher metadata and an `asInvoker` manifest. If Windows displays "Windows protected your PC", verify the download against `SHA256SUMS.txt` before choosing **More info** > **Run anyway**. See `docs/WINDOWS_SIGNING_AND_TESTING.md`.

## What's new in 0.1.0-alpha.13

### Audio and effects

- Added Slipstream ALSA and WASAPI audio backends.
- Plumbline pitch correction uses Obsidian styling and Studio Matte controls, with its live pitch graph and clickable scale keys.
- Channel EQ response nodes are easier to grab and drag.

### Drum Machine

- Load a kit from a folder without leaving the existing pad view.

Licensed under the GNU General Public License v3 or later.
