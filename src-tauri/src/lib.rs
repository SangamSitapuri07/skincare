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

/// The hotkey table, registered on startup and after settings changes.
///
/// Every entry is fixed except capture and ask, which the user can rebind.
/// `Alt`-based single letters are used for the "no capture" actions, and
/// `Ctrl+Shift` for anything that touches the screen or the model, so a
/// reflexive Ctrl+X in another app cannot fire a capture.
fn hotkeys_for(stored: &settings::StoredSettings) -> Vec<(Shortcut, &'static str)> {
    let mut table: Vec<(Shortcut, &'static str)> = Vec::new();

    // First registration wins. This matters because the user's capture hotkey
    // defaults to the same combination as the fixed entry below; registering
    // both would make the second `RegisterHotKey` fail and log a spurious
    // error on every launch.
    let mut add = |accel: &str, action: &'static str| {
        match shortcut_from(accel) {
            Some(s) if !table.iter().any(|(existing, _)| *existing == s) => {
                table.push((s, action));
            }
            Some(_) => {}
            None => eprintln!("ghost-panel: ignoring unparsable hotkey '{accel}' for {action}"),
        }
    };

    // User-rebindable.
    add(&stored.capture_hotkey, "capture");
    add(&stored.ask_hotkey, "ask");

    // The single toggle: same key raises and dismisses the panel.
    add("Alt+/", "toggle");

    // Screenshot pipeline.
    add("CommandOrControl+Shift+S", "capture");
    add("CommandOrControl+Shift+D", "send");
    add("CommandOrControl+Shift+E", "debug");

    // Session controls.
    add("CommandOrControl+Shift+T", "typing");
    add("CommandOrControl+Shift+R", "reset-typing");

    // Appearance and help.
    add("Alt+H", "shortcuts");
    add("Alt+Z", "dim");

    // Escape hatches.
    add("CommandOrControl+Shift+G", "hide");
    add("CommandOrControl+Shift+P", "protect");
    add("CommandOrControl+Shift+Space", "summon");
    add("CommandOrControl+Shift+Q", "quit");

    table
}

/// Which action a pressed shortcut maps to, resolved from the current settings
/// so an edited hotkey takes effect without re-registering handlers.
fn action_for(app: &AppHandle, shortcut: Shortcut) -> &'static str {
    // One table, one pass. The fixed entries are registered after the user's
    // own two, and `hotkeys_for` drops duplicates keeping the first, so a
    // rebind to, say, Ctrl+Shift+Q silently wins over the quit shortcut rather
    // than firing both.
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
        // Re-ask about the pixels already captured, no second screenshot.
        "send" => assist::ask_last(app, providers::Mode::Quick),
        "debug" => assist::ask_last(app, providers::Mode::DebugCode),
        // Summon the panel with the question box ready, so the user can type
        // the question instead of always getting the default prompt.
        "ask" => assist::focus_question(app),
        // One key that both raises and dismisses.
        "toggle" => toggle_panel(app),
        // View-only actions: the webview owns the state, Rust only asks.
        "typing" => emit_only(app, panel::EVENT_TYPING),
        "reset-typing" => emit_only(app, panel::EVENT_RESET),
        "shortcuts" => emit_only(app, panel::EVENT_SHORTCUTS),
        "dim" => emit_only(app, panel::EVENT_DIM),
        "hide" => panel::panic_hide(app),
        "protect" => toggle_protection(app),
        "summon" => panel::summon(app),
        "quit" => app.exit(0),
        _ => {}
    }
}

/// Raise the panel if it is hidden, dismiss it if it is visible.
///
/// Reading the real visibility each time (rather than keeping a flag) means
/// the hotkey stays correct even if the window is hidden by the close button,
/// the tray menu or the panic-hide key.
fn toggle_panel(app: &AppHandle) {
    let Some(window) = panel::panel(app) else { return };
    if window.is_visible().unwrap_or(false) {
        let _ = window.hide();
    } else {
        panel::summon(app);
    }
}

fn emit_only(app: &AppHandle, event: &str) {
    use tauri::Emitter;
    let _ = app.emit(event, ());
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
        // Holds the last screenshot in memory for the send/debug hotkeys.
        .manage(assist::LastShot::default())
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

            // Nothing on screen until the user asks for it.
            panel::start_hidden(&handle);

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
            assist::ask_last_shot,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn actions() -> Vec<&'static str> {
        hotkeys_for(&settings::StoredSettings::default())
            .into_iter()
            .map(|(_, action)| action)
            .collect()
    }

    /// Every key the user asked for must actually be registered. This catches
    /// a typo in an accelerator before a user does, because `shortcut_from`
    /// returns `None` silently for a string the parser rejects.
    #[test]
    fn the_whole_hotkey_table_parses() {
        let table = hotkeys_for(&settings::StoredSettings::default());
        // The default capture hotkey is also listed as a fixed entry, and
        // duplicates are dropped, so 2 + 12 - 1.
        assert_eq!(table.len(), 13, "got: {:?}", actions());
    }

    #[test]
    fn every_action_the_user_asked_for_is_present() {
        let present = actions();
        for expected in [
            "capture",
            "send",
            "debug",
            "typing",
            "reset-typing",
            "shortcuts",
            "dim",
            "quit",
            "toggle",
        ] {
            assert!(present.contains(&expected), "{expected} is missing: {present:?}");
        }
    }

    #[test]
    fn no_two_hotkeys_share_a_combination() {
        let table = hotkeys_for(&settings::StoredSettings::default());
        for (i, (a, action_a)) in table.iter().enumerate() {
            for (b, action_b) in table.iter().skip(i + 1) {
                assert_ne!(
                    a, b,
                    "both {action_a} and {action_b} claim the same key; the second \
                     registration would fail at runtime"
                );
            }
        }
    }

    /// Alt+`/` is the primary toggle, and the parser only accepts a fixed set
    /// of key names, so this is worth pinning.
    #[test]
    fn the_toggle_key_is_alt_slash() {
        let toggle = hotkeys_for(&settings::StoredSettings::default())
            .into_iter()
            .find(|(_, action)| *action == "toggle")
            .map(|(shortcut, _)| shortcut)
            .expect("toggle must be registered");
        // `Display` is modifiers lowercase, then the `Code` name verbatim:
        // "alt+" + "Slash".
        assert_eq!(toggle.to_string(), "alt+Slash");
    }

    #[test]
    fn a_rebind_wins_over_a_fixed_shortcut_without_duplicating_it() {
        let mut stored = settings::StoredSettings::default();
        // Steal Ctrl+Shift+D, which the fixed table uses for "send".
        stored.capture_hotkey = "CommandOrControl+Shift+D".into();
        let table = hotkeys_for(&stored);

        let capture = table
            .iter()
            .find(|(_, action)| *action == "capture")
            .expect("capture must still be registered");
        assert_eq!(capture.0.to_string(), "shift+control+KeyD");

        // `send` must have given up the combination rather than colliding.
        assert!(
            !table.iter().any(|(s, action)| *action == "send" && *s == capture.0),
            "send kept a combination the user rebound to capture"
        );
        // And no duplicate combinations exist anywhere in the result.
        for (i, (a, _)) in table.iter().enumerate() {
            for (b, _) in table.iter().skip(i + 1) {
                assert_ne!(a, b);
            }
        }
    }
}
