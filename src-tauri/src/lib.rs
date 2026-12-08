//! Ghost Panel — a small always-on-top window that stays visible on your
//! monitor but is left out of screen recordings, screen shares and
//! screenshots.
//!
//! The mechanism differs per OS, and so does how much it can honestly promise:
//!
//! * **Windows 10 2004+ / 11** — `SetWindowDisplayAffinity(hwnd,
//!   WDA_EXCLUDEFROMCAPTURE)`, surfaced by Tauri as `set_content_protected`.
//!   DWM leaves the window out of the capture frame, so recorders show the
//!   desktop *behind* it instead of a black box. The only fully reliable
//!   platform.
//! * **macOS 14 and older** — `NSWindow.sharingType = .none` (same API).
//!   Legacy capture paths are blocked; full-screen capture was never certain.
//! * **macOS 15+** — ScreenCaptureKit ignores `sharingType`, so QuickTime and
//!   current Zoom/OBS still record the window. There is no public API to stop
//!   that, so the UI says so instead of pretending the toggle worked.
//! * **Linux** — nothing exists at the compositor level. Panic-hide is the
//!   only honest fallback.
//!
//! Two honesty notes are baked into the design:
//!
//! 1. Tauri has no `is_content_protected()` readback (unlike Electron), so the
//!    app tracks the last state *it requested* and re-arms it on focus rather
//!    than claiming a truth the OS never confirms.
//! 2. `content_protected` is per top-level window. Anything added later —
//!    dialogs, extra windows — needs its own call, which is why the one window
//!    this app creates goes through `protect_window`.

use serde::Serialize;
use std::sync::Mutex;
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, WebviewWindow, WindowEvent,
};
use tauri_plugin_global_shortcut::{Code, ShortcutState};

/// The one window this app manages, declared in tauri.conf.json so the hotkeys
/// and tray handlers can find it by label.
const PANEL: &str = "main";

/// Sent to the frontend whenever protection changes, whichever side changed it.
const EVENT_PROTECTION: &str = "ghost://protection";

/// Last state this app asked the OS for. Tauri cannot read the flag back, so
/// this is the source of truth for what a toggle should switch *to*.
struct ProtectionState(Mutex<bool>);

impl Default for ProtectionState {
    fn default() -> Self {
        Self(Mutex::new(false))
    }
}

#[derive(Clone, Serialize)]
struct ProtectionPayload {
    enabled: bool,
    /// `None` on success, the OS error string when the call failed.
    error: Option<String>,
    /// The platform's honest verdict, shown in the UI so nobody trusts the
    /// toggle more than the OS does.
    support: &'static str,
}

/// Whether this platform's `set_content_protected` call actually does
/// something.
///
/// This matters because the underlying Tauri call returns `Ok` everywhere:
/// on Linux `tao` compiles the call to a no-op, on macOS 15+ the flag is set
/// but ScreenCaptureKit ignores it. Reporting a bare success there would be a
/// green badge for a protection that does not exist, so the UI is told which
/// platform can be trusted.
fn exclusion_is_real() -> bool {
    #[cfg(target_os = "windows")]
    {
        true
    }
    #[cfg(target_os = "macos")]
    {
        // Genuine up to macOS 14. ScreenCaptureKit on 15+ ignores the flag, and
        // that is not detectable at runtime (only the recorder knows which
        // framework it uses), so the OS version is the signal. If the version
        // cannot be read, report "not real" rather than assume safe.
        macos_major_version().map(|v| v < 15).unwrap_or(false)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        false
    }
}

/// Best-effort macOS major version from `sw_vers`, used only to phrase the UI.
/// Deliberately does not pull in a crate for this.
#[cfg(target_os = "macos")]
fn macos_major_version() -> Option<u32> {
    let out = std::process::Command::new("sw_vers")
        .arg("-productVersion")
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.trim().split('.').next()?.parse().ok()
}

/// What this platform can actually do, in one line for the UI.
fn support_note() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Windows: the compositor drops this window from captures on Windows 10 2004 and newer. Older builds show a black box instead."
    }
    #[cfg(target_os = "macos")]
    {
        "macOS 14 and older: hidden from legacy capture. macOS 15 and newer: ScreenCaptureKit still records this window, so use the panic-hide hotkey."
    }
    #[cfg(target_os = "linux")]
    {
        "Linux: no compositor-level exclusion exists. Use the panic-hide hotkey while something is recording."
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        "This platform has no known capture exclusion."
    }
}

fn panel(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(PANEL)
}

/// Apply (or clear) capture protection on one window.
///
/// The Tauri call is made everywhere so the state is set even on platforms
/// that ignore it. But a bare `Ok(())` from Tauri is not evidence of anything:
/// on Linux the flag is never applied, and on macOS 15+ the OS ignores it while
/// still returning success. So on platforms where exclusion is not real this
/// returns an explanatory error instead of a false positive, and the caller
/// keeps the toggle honest.
fn protect_window(window: &WebviewWindow, protected: bool) -> Result<(), String> {
    window
        .set_content_protected(protected)
        .map_err(|e| e.to_string())?;

    // Turning protection *off* is always fine to report as done.
    if protected && !exclusion_is_real() {
        return Err(support_note().to_string());
    }

    Ok(())
}

/// The last state we asked for.
fn requested(app: &AppHandle) -> bool {
    app.state::<ProtectionState>()
        .0
        .lock()
        .map(|s| *s)
        .unwrap_or(false)
}

/// Store the requested state and tell the UI about it.
fn record(app: &AppHandle, enabled: bool, error: Option<String>) {
    if let Ok(mut state) = app.state::<ProtectionState>().0.lock() {
        *state = enabled;
    }
    let _ = app.emit(
        EVENT_PROTECTION,
        ProtectionPayload {
            enabled,
            error,
            support: support_note(),
        },
    );
}

/// Flip protection. Shared by the hotkey, the tray menu and the UI button.
fn toggle_protection(app: &AppHandle) {
    let next = !requested(app);
    let Some(window) = panel(app) else {
        record(app, false, Some("panel window not found".into()));
        return;
    };

    match protect_window(&window, next) {
        Ok(()) => record(app, next, None),
        // Keep the state we actually ended up in, so the badge cannot claim a
        // protection the OS refused.
        Err(err) => record(app, !next, Some(err)),
    }
}

/// Bring the panel back after panic-hide, or focus it if already visible.
fn summon(app: &AppHandle) {
    let Some(window) = panel(app) else { return };
    if !window.is_visible().unwrap_or(false) {
        let _ = window.show();
    }
    let _ = window.unminimize();
    let _ = window.set_focus();
    // Hiding and re-showing can drop the display affinity, so re-apply
    // whatever the user last asked for.
    if requested(app) {
        let _ = protect_window(&window, true);
    }
}

/// The escape hatch that works on every platform: get the window off screen
/// entirely, so there is nothing for a recorder to see.
fn panic_hide(app: &AppHandle) {
    if let Some(window) = panel(app) {
        let _ = window.hide();
    }
}

// ---------------------------------------------------------------------------
// Commands callable from the webview
// ---------------------------------------------------------------------------

/// Turn capture protection on or off. Returns the state we end up in; on
/// failure the previous state is kept and the error is returned.
#[tauri::command]
fn set_capture_protection(app: AppHandle, enabled: bool) -> Result<bool, String> {
    let window = panel(&app).ok_or("panel window not found")?;
    match protect_window(&window, enabled) {
        Ok(()) => {
            record(&app, enabled, None);
            Ok(enabled)
        }
        Err(err) => {
            let previous = requested(&app);
            record(&app, previous, Some(err.clone()));
            Err(err)
        }
    }
}

/// Last requested state plus the platform verdict, for the first render.
#[tauri::command]
fn protection_status(app: AppHandle) -> ProtectionPayload {
    ProtectionPayload {
        enabled: requested(&app),
        error: None,
        support: support_note(),
    }
}

/// Hide the panel completely (the hotkey escape hatch, as a button).
#[tauri::command]
fn hide_panel(app: AppHandle) {
    panic_hide(&app);
}

/// Let clicks fall through onto whatever is underneath, for overlay use.
/// Whole-window only, which is all the OS offers.
#[tauri::command]
fn set_click_through(app: AppHandle, enabled: bool) -> Result<(), String> {
    let window = panel(&app).ok_or("panel window not found")?;
    window
        .set_ignore_cursor_events(enabled)
        .map_err(|e| e.to_string())
}

/// Resize the panel to a logical size. Dragging the left edge also moves the
/// window left by the same amount, so the opposite edge stays put and the
/// panel behaves like a normal resizable window.
#[tauri::command]
fn resize_panel(app: AppHandle, width: f64, height: f64, from: String) -> Result<(), String> {
    let window = panel(&app).ok_or("panel window not found")?;
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let factor = if scale > 0.0 { scale } else { 1.0 };

    let target_w = width.max(260.0);
    let target_h = height.max(220.0);

    if from == "left" {
        let current_w = window.inner_size().map_err(|e| e.to_string())?.width as f64 / factor;
        let delta_w = target_w - current_w;
        let mut position = window.outer_position().map_err(|e| e.to_string())?;
        position.x -= (delta_w * factor).round() as i32;
        window
            .set_position(PhysicalPosition::new(position.x, position.y))
            .map_err(|e| e.to_string())?;
    }

    window
        .set_size(LogicalSize::new(target_w, target_h))
        .map_err(|e| e.to_string())
}

/// Drag the window from the webview; a frameless window has no title bar.
#[tauri::command]
fn start_drag(app: AppHandle) -> Result<(), String> {
    let window = panel(&app).ok_or("panel window not found")?;
    window.start_dragging().map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Setup
// ---------------------------------------------------------------------------

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(ProtectionState::default())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                // Ctrl/Cmd+Shift+G — hide the panel entirely. Works everywhere.
                .with_shortcut("CommandOrControl+Shift+G")
                .expect("valid shortcut")
                // Ctrl/Cmd+Shift+P — toggle capture protection.
                .with_shortcut("CommandOrControl+Shift+P")
                .expect("valid shortcut")
                // Ctrl/Cmd+Shift+Space — summon the panel back.
                .with_shortcut("CommandOrControl+Shift+Space")
                .expect("valid shortcut")
                .with_handler(|app, shortcut, event| {
                    if event.state != ShortcutState::Pressed {
                        return;
                    }
                    // Match the physical key rather than a formatted string, so
                    // changing the accelerator string cannot silently rewire
                    // which action a hotkey runs.
                    match shortcut.key {
                        Code::Space => summon(app),
                        Code::KeyG => panic_hide(app),
                        Code::KeyP => toggle_protection(app),
                        _ => {}
                    }
                })
                .build(),
        )
        .setup(|app| {
            let handle: AppHandle = app.handle().clone();

            if let Some(window) = app.get_webview_window(PANEL) {
                let _ = window.set_always_on_top(true);

                #[cfg(target_os = "macos")]
                {
                    // Float over full-screen apps and across every Space.
                    let _ = window.set_visible_on_all_workspaces(true);
                }

                // Re-apply protection after events that can drop it.
                let w = window.clone();
                let h = handle.clone();
                window.on_window_event(move |event| {
                    if matches!(event, WindowEvent::Focused(true)) && requested(&h) {
                        let _ = protect_window(&w, true);
                    }
                });

                // The close button should hide, not quit: quitting would leave
                // the user with no tray icon to bring the panel back, and a
                // window vanishing mid-recording looks like a crash.
                let w = window.clone();
                window.on_window_event(move |event| {
                    if let WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        let _ = w.hide();
                    }
                });
            }

            build_tray(&handle)?;

            // The flag is set on every platform (it is harmless where ignored),
            // but the toggle only starts ON where exclusion actually happens.
            if let Some(window) = app.get_webview_window(PANEL) {
                let _ = window.set_content_protected(true);
                if exclusion_is_real() {
                    record(&handle, true, None);
                } else {
                    record(&handle, false, Some(support_note().to_string()));
                }
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            set_capture_protection,
            protection_status,
            hide_panel,
            set_click_through,
            resize_panel,
            start_drag,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

/// Tray icon with the actions that must stay reachable while the panel is
/// hidden — otherwise panic-hide would be a one-way door.
fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "Show panel", true, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "Toggle protection", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &toggle, &quit])?;

    let mut builder = TrayIconBuilder::with_id("ghost-tray")
        .tooltip("Ghost Panel")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => summon(app),
            "toggle" => toggle_protection(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                summon(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    builder.build(app)?;
    Ok(())
}
