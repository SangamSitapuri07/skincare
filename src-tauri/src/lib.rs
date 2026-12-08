//! Ghost Panel — press a hotkey, the screen is captured with no popup, the
//! image goes to a vision model, and the answer appears in a floating panel
//! that screen recorders do not see.
//!
//! ## The pipeline
//!
//! ```text
//! hotkey ─► hide panel (120 ms) ─► capture display ─► downscale + JPEG
//!        ─► POST to provider ─► answer in the panel, panel restored
//! ```
//!
//! The hide-before-capture step is not cosmetic: without it the screenshot
//! contains the panel and possibly the previous answer, which would be both
//! ugly and a needless leak of one answer into the next request.
//!
//! ## Capture invisibility, honestly
//!
//! * **Windows 10 2004+ / 11** — `SetWindowDisplayAffinity(hwnd,
//!   WDA_EXCLUDEFROMCAPTURE)` via Tauri's `set_content_protected`. DWM drops
//!   the panel from capture frames, so a screen recording shows the desktop
//!   behind it rather than a black box. This is the only fully reliable
//!   platform.
//! * **macOS 14 and older** — `NSWindow.sharingType = .none` (same API). Hides
//!   the panel from legacy capture paths.
//! * **macOS 15+** — ScreenCaptureKit ignores that flag, so the panel *is*
//!   recorded. There is no public API to prevent it, and the app says so
//!   instead of pretending.
//! * **Linux** — the Tauri call is a no-op; panic-hide is the only fallback.
//!
//! Note the two separate things this buys you: the *hotkey* never shows UI on
//! screen (nothing to hide), and the *panel* is hidden from recorders where the
//! OS allows it.

mod assist;
mod capture;
mod envfile;
mod panel;
mod providers;
mod settings;

use serde::Serialize;
use std::sync::Mutex;
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Manager, WebviewWindow,
};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

/// Last protection state this app asked the OS for. Tauri cannot read the flag
/// back, so this is the source of truth for what a toggle switches *to*.
struct ProtectionState(Mutex<bool>);

impl Default for ProtectionState {
    fn default() -> Self {
        Self(Mutex::new(false))
    }
}

#[derive(Clone, Serialize)]
pub struct ProtectionPayload {
    pub enabled: bool,
    pub error: Option<String>,
    pub support: &'static str,
}

/// Whether this platform's `set_content_protected` call actually does
/// something.
///
/// This matters because the underlying Tauri call returns `Ok` everywhere: on
/// Linux `tao` compiles it to a no-op, and on macOS 15+ the flag is set but
/// ScreenCaptureKit ignores it. Reporting a bare success there would be a green
/// badge for protection that does not exist.
fn exclusion_is_real() -> bool {
    #[cfg(target_os = "windows")]
    {
        true
    }
    #[cfg(target_os = "macos")]
    {
        // Genuine up to macOS 14. ScreenCaptureKit on 15+ ignores the flag, and
        // that is not detectable at runtime (only the recorder knows which
        // framework it uses), so the OS version is the signal. If it cannot be
        // read, report "not real" rather than assume safe.
        macos_major_version().map(|v| v < 15).unwrap_or(false)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        false
    }
}

/// Best-effort macOS major version, used only to phrase the UI.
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
pub fn support_note() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Windows: the compositor drops this panel from captures on Windows 10 2004 and newer. Older builds show a black box instead."
    }
    #[cfg(target_os = "macos")]
    {
        "macOS 14 and older: hidden from legacy capture. macOS 15 and newer: ScreenCaptureKit still records this panel, so use the panic-hide hotkey."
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

fn requested(app: &AppHandle) -> bool {
    app.state::<ProtectionState>()
        .0
        .lock()
        .map(|s| *s)
        .unwrap_or(false)
}

fn record(app: &AppHandle, enabled: bool, error: Option<String>) {
    if let Ok(mut state) = app.state::<ProtectionState>().0.lock() {
        *state = enabled;
    }
    panel::emit_protection(app, enabled, error);
}

fn protect(window: &WebviewWindow, protected: bool) -> Result<(), String> {
    window
        .set_content_protected(protected)
        .map_err(|e| e.to_string())?;
    if protected && !exclusion_is_real() {
        return Err(support_note().to_string());
    }
    Ok(())
}

fn toggle_protection(app: &AppHandle) {
    let next = !requested(app);
    let Some(window) = panel::panel(app) else {
        record(app, false, Some("panel window not found".into()));
        return;
    };
    match protect(&window, next) {
        Ok(()) => record(app, next, None),
        // Keep the state we actually ended up in.
        Err(err) => record(app, !next, Some(err)),
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[tauri::command]
fn set_capture_protection(app: AppHandle, enabled: bool) -> Result<bool, String> {
    let window = panel::panel(&app).ok_or("panel window not found")?;
    match protect(&window, enabled) {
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

#[tauri::command]
fn protection_status(app: AppHandle) -> ProtectionPayload {
    ProtectionPayload {
        enabled: requested(&app),
        error: None,
        support: support_note(),
    }
}

#[tauri::command]
fn hide_panel(app: AppHandle) {
    panel::panic_hide(&app);
}

#[tauri::command]
fn set_click_through(app: AppHandle, enabled: bool) -> Result<(), String> {
    panel::set_click_through(&app, enabled)
}

#[tauri::command]
fn resize_panel(app: AppHandle, width: f64, height: f64, from: String) -> Result<(), String> {
    panel::resize(&app, width, height, &from)
}

#[tauri::command]
fn start_drag(app: AppHandle) -> Result<(), String> {
    panel::start_drag(&app)
}

/// Copy an answer to the clipboard from the Rust side, so the webview never
/// needs clipboard permission.
#[tauri::command]
fn copy_answer(app: AppHandle, text: String) -> Result<(), String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    if text.trim().is_empty() {
        return Ok(());
    }
    app.clipboard()
        .write_text(text)
        .map_err(|e| format!("cannot write to clipboard: {e}"))
}

// ---------------------------------------------------------------------------
// Hotkeys
// ---------------------------------------------------------------------------

/// Build a `Shortcut` from a stored accelerator string.
fn shortcut_from(text: &str) -> Option<Shortcut> {
    text.parse::<Shortcut>().ok()
}

/// The whole hotkey table, registered on startup and after settings changes.
///
/// Fixed actions (hide / protect / summon) plus the two user-configurable ones
/// (screenshot-and-ask). Matching on `Code` rather than a formatted string
/// means changing an accelerator cannot silently rewire an action.
fn hotkeys_for(stored: &settings::StoredSettings) -> Vec<(Shortcut, &'static str)> {
    let mut table = Vec::new();

    if let Some(s) = shortcut_from(&stored.capture_hotkey) {
        table.push((s, "capture"));
    }
    if let Some(s) = shortcut_from(&stored.ask_hotkey) {
        table.push((s, "ask"));
    }
    if let Some(s) = shortcut_from("CommandOrControl+Shift+G") {
        table.push((s, "hide"));
    }
    if let Some(s) = shortcut_from("CommandOrControl+Shift+P") {
        table.push((s, "protect"));
    }
    if let Some(s) = shortcut_from("CommandOrControl+Shift+Space") {
        table.push((s, "summon"));
    }

    table
}

/// Which action a pressed shortcut maps to, resolved from the current settings
/// so an edited hotkey takes effect without re-registering handlers.
fn action_for(app: &AppHandle, shortcut: Shortcut) -> &'static str {
    // Fixed actions first: if a user picks a hotkey that collides with one of
    // these, the app should not silently shadow its own anti-panic controls.
    for (candidate, action) in hotkeys_for(&settings::StoredSettings::default()) {
        if candidate == shortcut && action != "capture" && action != "ask" {
            return action;
        }
    }

    let (stored, _) = assist::load_settings(app);
    for (candidate, action) in hotkeys_for(&stored) {
        // `Shortcut` compares mods + key, ignoring the `repeat` flag.
        if candidate == shortcut {
            return action;
        }
    }
    ""
}

fn dispatch(app: &AppHandle, action: &str) {
    match action {
        // Fire straight away with whatever question was last used.
        "capture" => {
            let (stored, _) = assist::load_settings(app);
            assist::run(app.clone(), stored.quick_question);
        }
        // Summon the panel with the question box ready, so the user can type
        // the question instead of always getting the default prompt.
        "ask" => assist::focus_question(app),
        "hide" => panel::panic_hide(app),
        "protect" => toggle_protection(app),
        "summon" => panel::summon(app),
        _ => {}
    }
}

/// Register every shortcut, replacing whatever was registered before.
/// The handler itself is installed once on the plugin; this only manages which
/// key combinations are grabbed, so re-arming after a settings edit is cheap.
fn arm_hotkeys(app: &AppHandle) {
    let manager = app.global_shortcut();
    let _ = manager.unregister_all();

    let (stored, _) = assist::load_settings(app);
    for (shortcut, action) in hotkeys_for(&stored) {
        if let Err(err) = manager.register(shortcut) {
            eprintln!("ghost-panel: cannot register {action} hotkey ({shortcut}): {err}");
        }
    }
}

/// Say once, on stderr, where the key came from. `npm run dev` shows this, and
/// it is the difference between "the app is broken" and "the key is in the
/// wrong directory".
fn report_env(app: &AppHandle) {
    let dir = app
        .path()
        .app_config_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."));
    let (env, files) = envfile::load(Some(dir.clone()));
    let providers: Vec<&str> = providers::PROVIDERS
        .iter()
        .copied()
        .filter(|id| env.key_for(id).is_some())
        .collect();

    match files.first() {
        // A `.env` that exists but sets no key is a different problem from no
        // `.env` at all, and the message has to distinguish them.
        Some(file) if providers.is_empty() => eprintln!(
            "ghost-panel: {} exists but sets no API key; add GROQ_API_KEY=...",
            file.display()
        ),
        Some(file) => eprintln!(
            "ghost-panel: keys loaded for {} from {}",
            providers.join(", "),
            file.display()
        ),
        None => {
            // Name the path the app actually checked, not a generic hint.
            let paths = envfile::search_paths(Some(dir));
            eprintln!(
                "ghost-panel: no .env found; copy .env.example to {} or paste a key in Settings",
                paths
                    .first()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| ".env".to_string())
            );
        }
    }
}

/// Save settings and immediately apply any hotkey change.
#[tauri::command]
fn save_settings(app: AppHandle, patch: settings::SettingsPatch) -> Result<settings::PublicSettings, String> {
    let updated = assist::update_settings(app.clone(), patch)?;
    arm_hotkeys(&app);
    Ok(updated)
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
                .with_handler(|app, shortcut, event| {
                    if event.state != ShortcutState::Pressed {
                        return;
                    }
                    // `shortcut` is `&Shortcut`; `HotKey` is `Copy`.
                    dispatch(app, action_for(app, *shortcut));
                })
                .build(),
        )
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(|app| {
            let handle: AppHandle = app.handle().clone();

            if let Some(window) = app.get_webview_window(panel::PANEL) {
                let _ = window.set_always_on_top(true);

                #[cfg(target_os = "macos")]
                {
                    let _ = window.set_visible_on_all_workspaces(true);
                }

                let h = handle.clone();
                panel::wire_window_events(&window, &handle, move || requested(&h));
            }

            build_tray(&handle)?;
            arm_hotkeys(&handle);
            report_env(&handle);

            // The flag is set on every platform (harmless where ignored), but
            // the toggle only starts ON where exclusion actually happens.
            if let Some(window) = app.get_webview_window(panel::PANEL) {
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
            copy_answer,
            assist::capture_and_ask,
            assist::ask_about_file,
            assist::get_settings,
            assist::reload_env,
            save_settings,
            assist::list_displays,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

/// Tray icon with the actions that must stay reachable while the panel is
/// hidden — otherwise panic-hide would be a one-way door.
fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "Show panel", true, None::<&str>)?;
    let ask = MenuItem::with_id(app, "ask", "Ask about screen", true, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "Toggle panel invisibility", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &ask, &toggle, &quit])?;

    let mut builder = TrayIconBuilder::with_id("ghost-tray")
        .tooltip("Ghost Panel")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => panel::summon(app),
            "ask" => assist::run(app.clone(), String::new()),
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
                panel::summon(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    builder.build(app)?;
    Ok(())
}
