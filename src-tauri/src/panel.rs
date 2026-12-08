//! Everything the panel window needs: protection, dragging, resizing and the
//! "get it out of the way for a second" dance used before a screenshot.
//!
//! The dance matters. If the panel is on screen when the hotkey fires, a naive
//! capture puts the panel (and the previous answer) into the screenshot, which
//! is both ugly and a privacy leak into a third-party API. So the capture path
//! hides the panel, waits for the compositor to actually remove it, captures,
//! and brings it straight back.

use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, WebviewWindow, WindowEvent,
};

pub const PANEL: &str = "main";

/// Sent to the UI when protection changes, whichever side changed it.
pub const EVENT_PROTECTION: &str = "panel://protection";

/// View-only commands from the hotkey table. Rust owns the key registration;
/// the webview owns what these look like, so these are pure notifications.
pub const EVENT_TYPING: &str = "panel://typing";
pub const EVENT_RESET: &str = "panel://reset-typing";
pub const EVENT_SHORTCUTS: &str = "panel://shortcuts";
pub const EVENT_DIM: &str = "panel://dim";

pub fn panel(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(PANEL)
}

/// Show the panel, then put the taskbar/Alt-Tab hiding back.
///
/// `ShowWindow` is documented to reset the extended window style on some
/// Windows builds, which silently undoes `WS_EX_TOOLWINDOW`. Every path that
/// shows the panel has to go through here rather than calling `show()`
/// directly — a panel that reappears in Alt-Tab after the first summon is
/// exactly the failure that produces.
///
/// The re-apply is best-effort by design: failing to set an extended style must
/// never stop the panel from being shown, because the visible window is the
/// user's only way back.
pub(crate) pub(crate) fn show_and_rehide(window: &WebviewWindow) {
    let _ = window.show();

    // Respect the setting: with hiding turned off the panel belongs in the
    // taskbar, and re-applying the style anyway would silently ignore a choice
    // the user made with `Alt+N`.
    #[cfg(windows)]
    {
        let _ = &window;
        crate::apply_hiding_to(window);
    }
}

/// Bring the panel back, or focus it if it is already visible.
pub fn summon(app: &AppHandle) {
    let Some(window) = panel(app) else { return };
    if !window.is_visible().unwrap_or(false) {
        show_and_rehide(&window);
    }
    let _ = window.unminimize();
    let _ = window.set_focus();
}

/// Start with the panel hidden.
///
/// The app is meant to be invisible until asked for: it registers its hotkeys,
/// sits in the tray, and shows nothing at all on launch. `visible: false` in
/// the window config is the real setting; this makes it explicit at runtime
/// too, because a hidden-at-start window is the one behaviour a user is most
/// likely to read as "it did not launch".
pub fn start_hidden(app: &AppHandle) {
    if let Some(window) = panel(app) {
        let _ = window.hide();
    }
}

/// The escape hatch: get the window off screen entirely. Works on every
/// platform because no capture API is involved.
pub fn panic_hide(app: &AppHandle) {
    if let Some(window) = panel(app) {
        let _ = window.hide();
    }
}

/// Hide the panel long enough for one capture, then restore it.
///
/// `run` executes while the panel is hidden. The panel is restored even if
/// `run` fails, so an API error cannot leave the user with no way back other
/// than the tray icon.
pub fn with_panel_hidden<T>(app: &AppHandle, run: impl FnOnce() -> T) -> T {
    let Some(window) = panel(app) else {
        return run();
    };

    let was_visible = window.is_visible().unwrap_or(true);
    if was_visible {
        let _ = window.hide();
        // Let the compositor actually drop the window from the frame. 120 ms
        // is under a blink and comfortably more than one compositor tick at
        // 60 Hz; without it Windows occasionally catches the panel mid-fade.
        std::thread::sleep(std::time::Duration::from_millis(120));
    }

    let out = run();

    if was_visible {
        show_and_rehide(&window);
        let _ = window.set_focus();
    }

    out
}

/// Grow the panel when an answer needs scrolling, never shrink it.
///
/// The panel is deliberately small (~3x3 in); this only nudges it taller when
/// the model returns more text than fits, and it respects a size the user set
/// by hand.
pub fn ensure_height(app: &AppHandle, wanted: f64) {
    let Some(window) = panel(app) else { return };

    let scale = window.scale_factor().unwrap_or(1.0);
    let factor = if scale > 0.0 { scale } else { 1.0 };
    let target = wanted.clamp(200.0, 620.0);

    let current = window
        .inner_size()
        .map(|s| s.height as f64 / factor)
        .unwrap_or(target);

    // Only grow for content; never shrink a window the user resized by hand.
    if target <= current + 1.0 {
        return;
    }

    let width = window
        .inner_size()
        .map(|s| s.width as f64 / factor)
        .unwrap_or(420.0);

    let _ = window.set_size(LogicalSize::new(width, target));
}

pub fn set_click_through(app: &AppHandle, enabled: bool) -> Result<(), String> {
    let window = panel(app).ok_or("panel window not found")?;
    window
        .set_ignore_cursor_events(enabled)
        .map_err(|e| e.to_string())
}

/// Resize the panel to a logical size, keeping the opposite edge anchored when
/// the left edge is dragged.
pub fn resize(app: &AppHandle, width: f64, height: f64, from: &str) -> Result<(), String> {
    let window = panel(app).ok_or("panel window not found")?;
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

pub fn start_drag(app: &AppHandle) -> Result<(), String> {
    let window = panel(app).ok_or("panel window not found")?;
    window.start_dragging().map_err(|e| e.to_string())
}

/// Keep `content_protected` armed after the events that can drop it, and hide
/// instead of quit on close (a close during a recording would look like a
/// crash and leave no tray icon to bring the panel back).
pub fn wire_window_events(window: &WebviewWindow, app: &AppHandle, tracked: impl Fn() -> bool + Send + 'static) {
    let w = window.clone();
    let h = app.clone();
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Focused(true)) && tracked() {
            let _ = w.set_content_protected(true);
        }
    });

    let w = window.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let _ = w.hide();
        }
    });
}

/// Tell the UI that protection changed.
pub fn emit_protection(app: &AppHandle, enabled: bool, error: Option<String>) {
    let _ = app.emit(
        EVENT_PROTECTION,
        crate::ProtectionPayload {
            enabled,
            error,
            support: crate::support_note(),
        },
    );
}
