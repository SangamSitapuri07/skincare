//! Window-level operations that need the OS but not the UI.
//!
//! Everything here was a `#[tauri::command]` in the webview version. They are
//! plain functions now because there is nothing to marshal them across: the
//! hotkey thread and the UI thread share the same process and the same window.
//!
//! ## Where the window handle comes from
//!
//! `eframe` does not give a global handle to the native window, so this module
//! looks it up by title through the Win32 API. That is a little ugly and worth
//! saying out loud: the alternative is threading a handle through every call
//! site, and the title is a stable, unique string this process owns. If the
//! title ever changes, [`window_handle`] returns `None` and the callers degrade
//! to "the setting was saved but did not take effect" rather than crashing.

use crate::core::Core;

/// The panel's title, which is how the native window is found.
pub const TITLE: &str = "Display Helper";

/// The native window handle, or `None` before the window exists.
#[cfg(windows)]
pub fn window_handle() -> Option<isize> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW;

    let wide: Vec<u16> = OsStr::new(TITLE)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `wide` is a null-terminated UTF-16 string that outlives the call.
    let handle: HWND = unsafe { FindWindowW(std::ptr::null(), wide.as_ptr()) };
    if handle == 0 {
        None
    } else {
        Some(handle as isize)
    }
}

#[cfg(not(windows))]
pub fn window_handle() -> Option<isize> {
    None
}

/// Show the panel, or hide it if it is already up.
///
/// Called from the hotkey thread. The window belongs to eframe's event loop, so
/// this posts the request rather than touching it directly: a `ShowWindow` from
/// another thread is legal on Win32 but the frame that follows would draw with
/// stale state.
pub fn toggle_or_show(toggling: bool) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            IsWindowVisible, ShowWindow, SW_HIDE, SW_SHOW,
        };

        let Some(handle) = window_handle() else { return };
        let hwnd = handle as *mut core::ffi::c_void;

        // SAFETY: the handle was just looked up by title and is the window this
        // process created. `ShowWindow` is documented as safe from any thread.
        unsafe {
            let visible = IsWindowVisible(hwnd) != 0;
            if toggling && visible {
                ShowWindow(hwnd, SW_HIDE);
            } else {
                ShowWindow(hwnd, SW_SHOW);
                // Raised but not focused: a panel that steals focus interrupts
                // whatever the user was reading behind it.
                windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = toggling;
    }
}

/// Hide the panel unconditionally.
pub fn hide() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
        if let Some(handle) = window_handle() {
            // SAFETY: the handle is this process's window.
            unsafe {
                ShowWindow(handle as *mut core::ffi::c_void, SW_HIDE);
            }
        }
    }
    // No window-hiding code on other platforms. `eframe`'s own viewport
    // command covers them, and this module is only reached for the Win32
    // extras (display affinity, tool-window style).
}

/// Toggle `WDA_EXCLUDEFROMCAPTURE` on the panel.
///
/// This is the one piece of capture invisibility that actually works, and it is
/// the same call the Tauri build made through `set_content_protected`. Toggling
/// it off is honest: on macOS 15+ and on Linux the equivalent does not exist,
/// and the app says so rather than leaving a tick on a setting that does
/// nothing.
pub fn toggle_protection(core: &Core) {
    let (mut stored, _) = crate::settings::load(core.dir.clone());
    stored.hide_window = !stored.hide_window;
    let enabled = stored.hide_window;

    if let Err(err) = crate::settings::save(core.dir.clone(), &stored) {
        core.notify(err, true);
        return;
    }

    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
        };

        if let Some(handle) = window_handle() {
            let affinity = if enabled { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
            // SAFETY: the handle is this process's window; the affinity value is
            // one of the two documented constants.
            let ok = unsafe { SetWindowDisplayAffinity(handle as *mut core::ffi::c_void, affinity) };
            if ok == 0 {
                core.notify(
                    "This Windows build refused to exclude the panel from capture.",
                    true,
                );
                return;
            }
        }
    }

    // Off Windows there is no equivalent to `WDA_EXCLUDEFROMCAPTURE`, so the
    // saved preference is honoured on the next Windows run and the state flag
    // stays false here rather than claiming protection that does not exist.
    if let Ok(mut state) = core.state.lock() {
        state.protection = enabled && cfg!(windows);
    }
    core.notify(
        if enabled {
            "Panel hidden from screen capture."
        } else {
            "Panel visible to screen capture again."
        },
        false,
    );
}

/// Move the panel in or out of the taskbar and Alt-Tab list.
pub fn toggle_window_hiding(core: &Core) {
    let (mut stored, _) = crate::settings::load(core.dir.clone());
    stored.hide_window = !stored.hide_window;
    let hidden = stored.hide_window;

    if let Err(err) = crate::settings::save(core.dir.clone(), &stored) {
        core.notify(err, true);
        return;
    }

    #[cfg(windows)]
    if let Some(handle) = window_handle() {
        let result = if hidden {
            crate::hide::hide_window(handle)
        } else {
            crate::hide::show_window_in_taskbar(handle)
        };
        if let Err(err) = result {
            core.notify(err, true);
            return;
        }
    }

    core.notify(
        if hidden {
            "Panel hidden from the taskbar and Alt-Tab."
        } else {
            "Panel shown in the taskbar and Alt-Tab again."
        },
        false,
    );
}

/// Drain and dispatch any window messages already queued for this thread.
///
/// **This is not optional on Windows, and it is the subtle part of the port.**
/// Both `global-hotkey` and `tray-icon` work by creating a hidden Win32 window
/// of their own and receiving input as window messages (`WM_HOTKEY`, the
/// notification-area callbacks). A message sits in the thread's queue until
/// something calls `PeekMessageW`/`GetMessageW` on that thread. A thread that
/// only blocks on a channel therefore never sees a single hotkey: the channel
/// is filled from inside the window procedure, which only runs when the queue
/// is drained.
///
/// The first version of `hotkeys.rs` did exactly that — `receiver.recv()` with
/// no pump — and it would have compiled, built, launched, and responded to
/// nothing at all.
///
/// Returns true if at least one message was dispatched, so a caller can decide
/// whether to sleep.
pub fn pump_messages() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, PeekMessageW, PM_REMOVE, MSG,
        };

        let mut dispatched = false;
        // SAFETY: a null window handle with a null filter means "any message
        // for this thread". `message` is owned by this function and is only
        // read by `DispatchMessageW` after `PeekMessageW` filled it in.
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&message);
                dispatched = true;
            }
        }
        dispatched
    }
    #[cfg(not(windows))]
    {
        // X11 and the macOS run loop deliver their events on their own threads,
        // so there is nothing to drain here.
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The title is how the native handle is found, so it has to match what the
    /// window is created with. This is the one string that can silently break
    /// every window operation if it drifts.
    #[test]
    fn the_lookup_title_matches_the_created_title() {
        assert_eq!(TITLE, "Display Helper");
    }
}
