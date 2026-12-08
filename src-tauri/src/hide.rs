//! Hiding the panel from the taskbar and Alt-Tab, and from name-level
//! recognition in a process list.
//!
//! What this file **can** do, and does:
//!
//! * Remove the panel's window from the taskbar and from Alt-Tab
//!   (`WS_EX_TOOLWINDOW` + re-applied after every show/hide cycle, because
//!   `ShowWindow` resets the extended style on some Windows builds).
//!
//! What this file **cannot** do, and does not pretend to:
//!
//! * Hide the process from Task Manager. Every user-mode process appears in
//!   Task Manager's Processes, Details and Users tabs, and none of the three
//!   can be edited from inside the process. The list is built from
//!   `NtQuerySystemInformation`, which a process can only change by hooking it
//!   from another process — the mechanism rootkits use, and the reason such
//!   binaries are unsigned, flagged, and unusable on a machine you actually
//!   work on. There is no supported API, no manifest flag, and no Tauri setting
//!   that removes an entry. Anyone telling you otherwise is selling an
//!   `NtQuerySystemInformation` hook.
//!
//! What it *does* change is how recognizable the entry is. The window title and
//! the executable's name are ordinary strings; the process name shown by Task
//! Manager's Processes tab is derived from the executable's file description,
//! so a neutral name there means a process list that does not read
//! "Display Helper" to anyone glancing at it. The image on disk keeps its own name
//! (`display-helper.exe`) — renaming that at runtime is a documented trick, not a
//! supported operation, and it breaks code signing and updaters.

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

/// Put the panel back in the taskbar and Alt-Tab.
///
/// The counterpart to [`hide_window`], and the reason that function is a
/// toggle rather than a one-way door: `WS_EX_TOOLWINDOW` is a bit, and nothing
/// removes it on its own. Without this, turning the setting off wrote
/// `hide_window: false` to disk and left the style set until the next launch —
/// the setting said one thing and the window did another.
pub fn show_window_in_taskbar(handle: isize) -> Result<(), String> {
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

        let wanted = current & !(WS_EX_TOOLWINDOW as isize);
        if wanted != current {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE as i32, wanted);
        }
    }

    HIDDEN.store(false, Ordering::SeqCst);
    Ok(())
}

/// Whether hiding has been applied since launch.
pub fn is_hidden() -> bool {
    HIDDEN.load(Ordering::SeqCst)
}

/// Report what this machine lets the app actually do.
///
/// Used by the panel so the setting never claims more than it delivers. The
/// Task Manager sentence is deliberate: hiding the window and hiding the
/// process are different problems, and people reasonably assume one implies
/// the other. Saying so here is cheaper than being asked why the entry is
/// still there.
pub fn capability() -> &'static str {
    "window hidden from the taskbar and Alt-Tab. Task Manager still lists the process — no user-mode app can remove its own entry there"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_string_does_not_overclaim() {
        // The honest part matters: the string must name the limitation, or the
        // setting reads as "invisible", which it is not. Task Manager is the
        // specific thing people check, so it is the specific thing named.
        let text = capability();
        assert!(text.contains("Task Manager"), "{text}");
        assert!(text.contains("still lists the process"), "{text}");
        assert!(text.contains("no user-mode app"), "{text}");
    }

    #[test]
    fn hide_requires_a_window() {
        let err = hide_window(0).unwrap_err();
        assert!(err.contains("window handle"), "{err}");
    }

    /// The toggle has to work in both directions.
    ///
    /// `hide_window` used to be called from a branch that returned early when
    /// the setting was off, so `Alt+N` off meant "write the setting and change
    /// nothing until relaunch". Both functions reject a null handle the same
    /// way, which is what makes them interchangeable at the call site.
    #[test]
    fn showing_in_the_taskbar_requires_a_window_too() {
        let err = show_window_in_taskbar(0).unwrap_err();
        assert!(err.contains("window handle"), "{err}");
    }

    /// And calling the two in either order must not panic on the null handle
    /// path, because both are reached from a `Result`-ignoring call site.
    #[test]
    fn both_directions_report_rather_than_panic() {
        assert!(hide_window(0).is_err());
        assert!(show_window_in_taskbar(0).is_err());
    }
}
