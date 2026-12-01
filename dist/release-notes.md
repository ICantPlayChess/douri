### Dōri v0.1.0-alpha.13

Welcome to Dōri (道理) v0.1.0-alpha.13, a pure-Rust cross-platform digital audio workstation.

**Alpha release:** Expect bugs and back up your projects before opening them in this version.

> **Aria Early Development Warning:** The **Aria** vocal editor and UTAU/OpenUTAU/DiffSinger integration are very early in development right now and are not yet fully functional. Expect incomplete features, rough edges, and breaking changes across alpha releases.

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

### Audio, Effects & Plugin Hosting

- **Slipstream Audio:** Added Slipstream ALSA and WASAPI audio backends.
- **Native VST3 & CLAP Plugin Hosting (`prowave-plugin-host`):** Native Linux X11 & Windows `HWND` plugin editor hosting, persistent `plugin-cache.json` with `Failed Plug-ins` tracking, Obsidian A/B comparison toggle, and Studio Matte fallback parameter grids.
- **Plumbline, Channel EQ, Deepwater & Ripplegrid:** Plumbline pitch correction uses Obsidian styling and Studio Matte controls with a live pitch graph and clickable scale keys; Channel EQ response nodes are easier to grab and drag; integrated Deepwater, Ripplegrid, Lookout, and Inkwave with Obsidian theming and 20-locale parity.
- **Performance:** Added ~30 FPS playback and meter redraw throttling (`redraw::next_frame`).

### Aria Vocal Editor (Experimental / Early Development)

- Docked Aria vocal editor (`aria_editor.rs`), persistent UTAU/OpenUTAU voicebank & `.ust`/`.ustx` manager, dual-path background synthesis (external UTAU resampler CLI + zero-alloc Rust PSOLA), interactive `Pre`/`Ovl` timing handles, single-note audition, phrase-level render caching (`PHRASE_CACHE`), `.ust`/`.ustx` export, and DiffSinger (`dsconfig.yaml`) detection.

### Drum Machine & Automation

- **Drum Machine:** Load a kit from a folder without leaving the existing pad view.
- **MCP Server (`mcp_server.rs`):** Upgraded to 3 compact progressive-disclosure tools (`douri_discover`, `douri_exec`, sandboxed `rhai` `douri_script`) plus 5 live `douri://*` resources.

### Docs & Screenshots

- Refreshed `README.md`, `ROADMAP.md`, `docs/status.svg`, and `docs/screenshots/*.webp`.

Licensed under the GNU General Public License v3 or later.
