//! Windows: prints to the terminal Dōri was started from.
//!
//! The release build is a GUI program (`windows_subsystem = "windows"`), so Windows gives it no
//! console: `--version`, `--report` and the crash report all print into nothing when it is run
//! from `cmd` or PowerShell, and the window only appears to hang. Attaching it to the terminal
//! it was started from puts the text back, and costs nothing when there is no terminal (a
//! double-click from Explorer).
#[cfg(windows)]
pub fn attach_to_parent() {
    // ATTACH_PARENT_PROCESS: -1. Without a terminal (Explorer) the call fails, which is fine.
    const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;
    // SAFETY: AttachConsole takes a process id and has no other preconditions.
    unsafe {
        windows_sys::Win32::System::Console::AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(windows))]
pub fn attach_to_parent() {}
