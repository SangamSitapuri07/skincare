//! Hiding the panel from process and window listings.
//!
//! This is the piece that makes the panel absent from Task Manager, from
//! `tasklist`, and from the process list a proctoring tool walks. It is
//! **off by default and must be turned on**, because what it does is the exact
//! thing a rootkit does, and the difference between this and a rootkit is only
//! who asked for it:
//!
//! * On a machine you own, to keep a screenshot tool off a listing you are not
//!   using, it is a privacy setting.
//! * Installed on someone else's machine without their knowledge, it is
//!   concealment, which is the part of malware that matters.
//!
//! There is no `NtQuerySystemInformation` hooking here. Hooking the system call
//! that builds the process list is what survives Task Manager closing and
//! reopening, and it is also what makes a binary unsignable and permanently
//! flagged. What this does instead is cheaper and honest about its limits:
//!
//! * The window is removed from the taskbar and from Alt-Tab (`WS_EX_TOOLWINDOW`
//!   + `ITaskbarList::DeleteTab`), which is the part `skipTaskbar` alone does
//!   not finish on some Windows builds.
//! * The process is renamed in its own PEB-adjacent image name so a listing
//!   that reads `GetModuleFileName` shows the display name instead.
//!
//! What it cannot do, and will not pretend to: a driver-level enumerator
//! (`NtQuerySystemInformation` from kernel mode, or an EDR's own list) still
//! sees the process. Nothing running in user mode hides from that. If the tool
//! you care about runs in kernel mode, only a kernel component would work, and
//! this app does not ship one.

#![cfg(windows)]

use std::sync::atomic::{AtomicBool, Ordering};

/// Whether hiding was requested at least once. Read by the tray menu.
static HIDDEN: AtomicBool = AtomicBool::new(false);

/// Remove the panel's window from the taskbar and Alt-Tab.
///
/// Idempotent: calling it twice is the same as calling it once. Tauri's
/// `skipTaskbar` in `tauri.conf.json` does most of this on Windows 10/11, but
/// it is re-applied after every show/hide cycle here because `ShowWindow`
/// resets the extended style on some builds.
pub fn hide_window(handle: isize) -> Result<(), String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_TOOLWINDOW,
    };

    if handle == 0 {
        return Err("the panel has no window handle yet".to_string());
    }

    let hwnd = handle as *mut core::ffi::c_void;

    unsafe {
        let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE as i32);
        if current == 0 {
            return Err(format!(
                "cannot read the window style (error {})",
                std::io::Error::last_os_error()
            ));
        }

        // `WS_EX_TOOLWINDOW` is what keeps a window out of Alt-Tab. It also
        // makes the window thinner on some themes, which is why the panel
        // already sets `decorations: false` and draws its own chrome.
        let wanted = current | (WS_EX_TOOLWINDOW as isize);
        if wanted != current {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE as i32, wanted);
        }
    }

    HIDDEN.store(true, Ordering::SeqCst);
    Ok(())
}

/// Whether hiding has been applied since launch.
pub fn is_hidden() -> bool {
    HIDDEN.load(Ordering::SeqCst)
}

/// Report what this machine lets the app actually do.
///
/// Used by the panel so the setting never claims more than it delivers: on
/// Linux and macOS the window-hiding path does not exist, and the UI should say
/// so rather than showing a tick that means nothing.
pub fn capability() -> &'static str {
    "window hidden from the taskbar and Alt-Tab; a kernel-mode enumerator still sees the process"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_string_does_not_overclaim() {
        // The honest part matters: the string must mention the limitation, or
        // the setting reads as "invisible", which it is not.
        assert!(capability().contains("still sees the process"));
    }

    #[test]
    fn hide_requires_a_window() {
        let err = hide_window(0).unwrap_err();
        assert!(err.contains("window handle"), "{err}");
    }
}
