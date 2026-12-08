//! Display Helper — press a hotkey, the screen is captured with no popup, the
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
mod gate;
// `hide` carries Win32 code and is compiled only where it can be linked. The
// commands that use it keep a non-Windows answer so the UI never has to know
// which platform it is on.
//
// The low-level keyboard hook behind "press any key to type". Windows only:
// no other platform has an equivalent that can see a keystroke aimed at
// another window, and the non-Windows stub says so rather than pretending.
mod hook;
#[cfg(windows)]
mod hide;
mod panel;
mod providers;
mod settings;
mod typer;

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

/// Where the session and machine binding live, and what the server last said
/// about this install. `None` means the launch check has not run yet.
struct Access {
    dir: std::path::PathBuf,
    grant: Mutex<Option<gate::Grant>>,
}

impl Access {
    fn new(dir: std::path::PathBuf) -> Self {
        Self {
            dir,
            grant: Mutex::new(None),
        }
    }

    fn set(&self, grant: Option<gate::Grant>) {
        if let Ok(mut slot) = self.grant.lock() {
            *slot = grant;
        }
    }

    fn get(&self) -> Option<gate::Grant> {
        self.grant.lock().ok().and_then(|slot| slot.clone())
    }
}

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
            None => eprintln!("display-helper: ignoring unparsable hotkey '{accel}' for {action}"),
        }
    };

    // User-rebindable.
    add(&stored.capture_hotkey, "capture");
    add(&stored.ask_hotkey, "ask");

    // The single toggle: same key raises and dismisses the panel.
    add("Alt+/", "toggle");

    // Screenshot pipeline.
    add("CommandOrControl+Shift+S", "capture");
    // Stage another frame without asking, for a multi-shot request.
    add("CommandOrControl+Shift+M", "stage");
    add("CommandOrControl+Shift+D", "send");
    add("CommandOrControl+Shift+E", "debug");

    // Solver modes: one key each, so the instruction is the whole difference
    // and the user never has to type it. Same numbering as the shortcuts card.
    add("Alt+1", "mode-quick");
    add("Alt+2", "mode-debug");
    add("Alt+3", "mode-explain");
    add("Alt+4", "mode-translate");

    // Session controls.
    add("CommandOrControl+Shift+T", "typing");
    add("CommandOrControl+Shift+R", "reset-typing");
    // Pause / resume a run in progress without losing the rest of the answer.
    add("Alt+C", "pause-type");
    // Press any key to type. A setting-free action: every press arms a
    // one-shot listener, and the wait ends when a key arrives.
    add("Alt+K", "arm-any-key");
    add("Alt+N", "toggle-hide-window");

    // The two-press path: arm on the first press, type on the second. No hook,
    // which is why it is the one that works on every platform.
    add("CommandOrControl+Shift+Y", "type");

    // Appearance and help.
    add("Alt+H", "shortcuts");
    add("Alt+Z", "dim");

    // Escape hatches.
    add("CommandOrControl+Shift+G", "hide");
    // Cancels an armed typing run. A registered hotkey, not a hook.
    add("CommandOrControl+Shift+X", "cancel-type");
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
        // Fire straight away with whatever question was last used, in the mode
        // most recently picked with Alt+1..4.
        "capture" => {
            let (stored, _) = assist::load_settings(app);
            let mode = app
                .try_state::<assist::ActiveMode>()
                .map(|m| m.get())
                .unwrap_or_default();
            assist::run_with_mode(app.clone(), stored.quick_question, mode);
        }
        // Stage one more frame instead of asking about it yet.
        "stage" => assist::stage_shot(app),
        // Send everything staged (or the last shot) in one request.
        "send" => {
            let (stored, _) = assist::load_settings(app);
            assist::send_staged(app, stored.quick_question, providers::Mode::Quick);
        }
        "debug" => {
            let (stored, _) = assist::load_settings(app);
            assist::send_staged(app, String::new(), providers::Mode::DebugCode);
        }

        // One hotkey per solver mode. The mode is remembered by the panel so the
        // next plain capture uses it too, instead of silently reverting.
        action @ ("mode-quick" | "mode-debug" | "mode-explain" | "mode-translate") => {
            let mode = providers::Mode::from_id(
                action.trim_start_matches("mode-"),
            );
            if let Some(state) = app.try_state::<assist::ActiveMode>() {
                state.set(mode);
            }
            assist::notify(
                app,
                &format!("{} mode. Capture to ask.", mode.label()),
                false,
            );
        }
        // Arm the typer; the next keypress types the answer.
        "type" => arm_typer(app),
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
        "cancel-type" => {
            // Both halves: the armed answer, and any listener still waiting for
            // the keypress that would have started typing it.
            hook::stop();
            if let Some(typer) = app.try_state::<typer::Typer>() {
                typer.cancel();
                assist::notify(app, "Typing cancelled.", false);
            }
        }
        // Alt+K is the press-any-key path: arm, then the user's next keystroke
        // in any window types. Ctrl+Shift+Y is the deliberate two-press path
        // and is deliberately a different function - they used to share one,
        // which made Alt+K need a second Alt+K.
        "arm-any-key" => arm_any_key(app),
        "toggle-hide-window" => {
            let (mut stored, _) = assist::load_settings(app);
            stored.hide_window = !stored.hide_window;
            let on = stored.hide_window;
            if let Err(err) = assist::save_settings_for(app, &stored) {
                assist::notify(app, &err, true);
                return;
            }
            apply_window_hiding(app);
            assist::notify(
                app,
                if on {
                    "Panel hidden from the taskbar and Alt-Tab."
                } else {
                    "Panel shown in the taskbar and Alt-Tab again (reopen to finish)."
                },
                false,
            );
        }
        // One key toggles, so a pause is never a one-way door.
        "pause-type" => {
            if let Some(typer) = app.try_state::<typer::Typer>() {
                let paused = if typer.is_paused() {
                    typer.resume()
                } else {
                    typer.pause()
                };
                assist::notify(
                    app,
                    if paused { "Typing paused. Alt+C to resume." } else { "Typing resumed." },
                    false,
                );
            }
        }
        "quit" => app.exit(0),
        _ => {}
    }
}

/// Raise the panel if it is hidden, dismiss it if it is visible.
///
/// Reading the real visibility each time (rather than keeping a flag) means
/// the hotkey stays correct even if the window is hidden by the close button,
/// the tray menu or the panic-hide key.
///
/// Dismissing also disarms the typer. That is the safe coupling: the panel is
/// the only place that shows "armed", so leaving it while armed would give the
/// user an invisible state where a later keypress types a stale answer into
/// whatever happens to be focused.
fn toggle_panel(app: &AppHandle) {
    let Some(window) = panel::panel(app) else { return };
    if window.is_visible().unwrap_or(false) {
        // Disarm everything on dismissal. An arm that outlived the panel would
        // be invisible until some later keypress typed a stale answer into
        // whatever had focus, which is the failure this coupling prevents.
        hook::stop();
        if let Some(typer) = app.try_state::<typer::Typer>() {
            if typer.cancel() {
                assist::notify(app, "Dismissed; typing disarmed.", false);
            }
        }
        let _ = window.hide();
    } else {
        panel::summon(app);
    }
}

fn emit_only(app: &AppHandle, event: &str) {
    use tauri::Emitter;
    let _ = app.emit(event, ());
}

/// Put this window into the state the saved setting asks for.
///
/// Called after every show, because `ShowWindow` resets the extended style on
/// some Windows builds, and from the `Alt+N` toggle. Both directions are
/// handled: the earlier version returned early when the setting was off, so
/// turning it off wrote `hide_window: false` to disk and left
/// `WS_EX_TOOLWINDOW` set until the next launch.
#[cfg(windows)]
pub(crate) fn apply_hiding_to(window: &tauri::WebviewWindow) {
    let Ok(h) = window.hwnd() else {
        eprintln!("display-helper: no window handle for hiding");
        return;
    };
    let hidden = assist::load_settings(window.app_handle()).0.hide_window;

    let result = if hidden {
        hide::hide_window(h.0 as isize)
    } else {
        hide::show_window_in_taskbar(h.0 as isize)
    };

    if let Err(err) = result {
        eprintln!("display-helper: window hiding change failed: {err}");
    }
}

#[cfg(not(windows))]
pub(crate) fn apply_hiding_to(_window: &tauri::WebviewWindow) {}

#[cfg(windows)]
fn apply_window_hiding(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(panel::PANEL) {
        apply_hiding_to(&window);
    }
}

#[cfg(not(windows))]
fn apply_window_hiding(_app: &AppHandle) {}

/// What the panel is allowed to claim about its own stealth.
///
/// Returned to the UI so a setting cannot render a tick for a capability this
/// platform does not have.
#[cfg(windows)]
fn hide_is_hidden() -> bool {
    hide::is_hidden()
}

#[cfg(not(windows))]
fn hide_is_hidden() -> bool {
    false
}

#[cfg(windows)]
fn stealth_note() -> String {
    hide::capability().to_string()
}

#[cfg(not(windows))]
fn stealth_note() -> String {
    "Window hiding is Windows only; the panel still starts hidden and lives in the tray.".to_string()
}

#[derive(Serialize)]
pub struct StealthStatus {
    /// True when the window is out of the taskbar and Alt-Tab.
    pub window_hidden: bool,
    /// Always false; the global keyboard hook was removed. Kept so the panel's
    /// existing shape does not change.
    pub any_key_armed: bool,
    /// What works, in plain language, including what does not.
    pub note: String,
}

#[tauri::command]
fn stealth_status(app: AppHandle) -> StealthStatus {
    let (stored, _) = assist::load_settings(app);
    StealthStatus {
        window_hidden: cfg!(windows) && stored.hide_window && hide_is_hidden(),
        // True only while Alt+K is waiting for its keypress. This is a live
        // reading, not a setting: the hook exists for those eight seconds and
        // not otherwise.
        any_key_armed: hook::is_active(),
        note: stealth_note(),
    }
}

/// Fire the armed answer on a background thread.
///
/// Shared by both typing paths so there is one place that reports what
/// happened. The 350 ms pause lets the user's focus change land before the
/// first synthesized keystroke arrives.
fn type_last_answer(app: &AppHandle) {
    let app_handle = app.clone();
    std::thread::spawn(move || {
        let typer = match app_handle.try_state::<typer::Typer>() {
            Some(t) => t,
            None => return,
        };
        std::thread::sleep(std::time::Duration::from_millis(350));
        match typer.trigger() {
            Ok(Some(text)) => {
                let chars = text.chars().count();
                assist::notify(&app_handle, &format!("Typed {chars} characters."), false);
            }
            Ok(None) => {}
            Err(err) => assist::notify(&app_handle, &err, true),
        }
    });
}

/// `Alt+K`: arm, then type on the next keypress anywhere.
///
/// The key that starts typing is not a hotkey. It is the user's own keystroke
/// in their own target window, observed once by `hook` and never stored. That
/// is the difference from `Ctrl+Shift+Y` below, which needs a second deliberate
/// hotkey press because a registered shortcut cannot see anything else.
fn arm_any_key(app: &AppHandle) {
    let Some(typer) = app.try_state::<typer::Typer>() else {
        return;
    };

    if !hook::available() {
        assist::notify(
            app,
            "Pressing any key to type needs Windows. Use Ctrl+Shift+Y here.",
            true,
        );
        return;
    }

    // Pressing the key again while armed disarms, so the shortcut is never a
    // one-way door the user has to wait eight seconds to escape.
    if hook::is_active() {
        hook::stop();
        assist::notify(app, "Cancelled.", false);
        return;
    }

    let Some(state) = app.try_state::<assist::LastAnswer>() else {
        return;
    };
    if state.get().trim().is_empty() {
        assist::notify(app, "No answer to type yet.", true);
        return;
    }

    let chars = match typer.arm(state.get()) {
        Ok(chars) => chars,
        Err(err) => {
            assist::notify(app, &err, true);
            return;
        }
    };

    assist::notify(
        app,
        &format!("Armed: {chars} characters. Press any key to type. Ctrl+Shift+X cancels."),
        false,
    );

    // The wait blocks on a message loop, so it cannot run on the event loop
    // thread that delivers the hotkey.
    let app_handle = app.clone();
    std::thread::spawn(move || {
        match hook::wait_for_keypress() {
            hook::ArmOutcome::Triggered => type_last_answer(&app_handle),
            hook::ArmOutcome::Abandoned(message) => {
                // Disarm: an armed typer with no listener would type on the
                // next Ctrl+Shift+Y, which is a different shortcut's job.
                if let Some(typer) = app_handle.try_state::<typer::Typer>() {
                    typer.cancel();
                }
                // "Cancelled." after Ctrl+Shift+X would repeat what that key
                // already said, so only report the cases the user did not just
                // trigger themselves.
                if message != "Cancelled." {
                    assist::notify(&app_handle, &message, true);
                }
            }
        }
    });
}

/// `Ctrl+Shift+Y`: arm on the first press, type on the second.
///
/// Kept because it is the path that works on every platform and because the
/// hotkey itself is the trigger — no hook, nothing observed outside this app.
fn arm_typer(app: &AppHandle) {
    let Some(typer) = app.try_state::<typer::Typer>() else {
        return;
    };

    // Second press while armed: go.
    if typer.is_armed() {
        type_last_answer(app);
        return;
    }

    let Some(state) = app.try_state::<assist::LastAnswer>() else {
        return;
    };
    if state.get().trim().is_empty() {
        assist::notify(app, "No answer to type yet.", true);
        return;
    }

    match typer.arm(state.get()) {
        Ok(chars) => {
            assist::notify(
                app,
                &format!(
                    "Armed: {chars} characters. Focus the target window, then Ctrl+Shift+Y. Ctrl+Shift+X cancels."
                ),
                false,
            );
        }
        Err(err) => assist::notify(app, &err, true),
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
            eprintln!("display-helper: cannot register {action} hotkey ({shortcut}): {err}");
        }
    }
}

/// Say once, on stderr, where the key came from. `npm run dev` shows this, and
/// it is the difference between "the app is broken" and "the key is in the
/// wrong directory".
/// Carry an existing install over to the renamed identifier.
///
/// The config directory is derived from the bundle identifier, so renaming
/// `app.ghostpanel.desktop` to `app.displayhelper.desktop` moves where the app
/// looks — and `session.json` lives in the old place. Without this, everyone
/// who had already signed in would be shown the sign-in card after updating and
/// would have to type their code again, for a reason that has nothing to do
/// with them.
///
/// Runs once: if the new directory already has a session, or the old directory
/// does not exist, there is nothing to do. Only files whose absence would be
/// felt are copied — the session, the machine binding, and settings.
fn migrate_config_dir() {
    let Ok(current) = std::env::var("APPDATA") else {
        return;
    };
    let old = std::path::PathBuf::from(&current).join("app.ghostpanel.desktop");
    if !old.is_dir() {
        return;
    }

    // `app_config_dir()` is not reachable without an AppHandle here, and this
    // has to run before the builder so the very first access check sees it.
    // Tauri puts the config under `%APPDATA%/<identifier>`, so the new path is
    // the same shape with the new name.
    let new = std::path::PathBuf::from(&current).join("app.displayhelper.desktop");
    if new.join("session.json").is_file() {
        return; // already migrated, or signed in here since
    }

    if std::fs::create_dir_all(&new).is_err() {
        return;
    }

    for name in ["session.json", "gate.json", "settings.json", ".env"] {
        let from = old.join(name);
        let to = new.join(name);
        if from.is_file() && !to.exists() {
            let _ = std::fs::copy(&from, &to);
        }
    }
}

fn report_env(app: &AppHandle) {
    let dir = app
        .path()
        .app_config_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."));
    let (env, files) = envfile::load(Some(dir.clone()));
    // Asked of the resolved view rather than the raw file, so "no key" means no
    // key *for the provider in force* — the case that actually breaks a request.
    let active = settings::EnvSettings::from_env(&env);
    let label = providers::provider_label(&active.provider);
    let providers: Vec<&str> = providers::PROVIDERS
        .iter()
        .copied()
        .filter(|id| env.key_for(id).is_some())
        .collect();

    // A key that is present but belongs to a provider that is not in force is
    // the single most confusing state this app can be in: the file looks
    // configured and the app behaves as if it were not. Reported for every
    // branch below, because a `.env` with only `GROQ_API_KEY=...` hits the
    // first one — `hosted` never reads a key, so `has_key` is false and the
    // old message claimed a key was missing from a file that visibly had one.
    let stray = active.stray_keys(&env);

    if active.provider == "hosted" {
        // Hosted needs no key at all. Say that plainly instead of naming a
        // variable to add, which would be advice for a different provider.
        match files.first() {
            Some(file) => eprintln!(
                "display-helper: provider is hosted (signed in with a code); no key is read, {} is not used",
                file.display()
            ),
            None => eprintln!(
                "display-helper: provider is hosted; no key needed, sign in with the code and password from the dashboard"
            ),
        }
    } else {
        match files.first() {
            // A `.env` that exists but has nothing the active provider can use
            // is a different problem from no `.env` at all — the file looks
            // right and the app still refuses.
            Some(file) if !active.has_key() => eprintln!(
                "display-helper: {} exists but has no {} key; add {}",
                file.display(),
                label,
                envfile::variable_for(&active.provider)
            ),
            Some(file) => eprintln!(
                "display-helper: {} key loaded for {} from {}",
                label,
                providers.join(", "),
                file.display()
            ),
            None => {
                // Name the path the app actually checked, not a generic hint.
                let paths = envfile::search_paths(Some(dir));
                eprintln!(
                    "display-helper: no .env found; copy .env.example to {} and add {}",
                    paths
                        .first()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| ".env".to_string()),
                    envfile::variable_for(&active.provider)
                );
            }
        }
    }

    if !stray.is_empty() {
        eprintln!(
            "display-helper: {} in .env is ignored — provider is {}; set PANEL_PROVIDER=groq to call Groq directly, or delete the key (hosted needs none)",
            stray.join(", "),
            active.provider
        );
    }
}

// ---------------------------------------------------------------------------
// Setup
// ---------------------------------------------------------------------------

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Before the builder: the first access check reads `session.json` out of the
    // config directory, and that directory moved with the rename.
    migrate_config_dir();

    tauri::Builder::default()
        .manage(ProtectionState::default())
        // Holds the last screenshot in memory for the send/debug hotkeys.
        .manage(assist::LastShot::default())
        // Screenshots staged for a multi-image request.
        .manage(assist::StagedShots::default())
        // The last answer, for the auto-typer.
        .manage(assist::LastAnswer::default())
        .manage(assist::ActiveMode::default())
        .manage(typer::Typer::default())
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

            // Where the session lives, and the last thing the server said about
            // this install. Registered before anything can ask for it.
            let config_dir = app
                .path()
                .app_config_dir()
                .unwrap_or_else(|_| std::path::PathBuf::from("."));
            app.manage(Access::new(config_dir));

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

            // Take the panel out of the taskbar and Alt-Tab when the setting
            // asks for it. Re-applied on every show, because `ShowWindow`
            // resets the extended style on some Windows builds.
            apply_window_hiding(&handle);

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
            stealth_status,
            hide_panel,
            set_click_through,
            resize_panel,
            start_drag,
            copy_answer,
            access_status,
            access_cached,
            access_sign_in,
            access_sign_out,
            assist::capture_and_ask,
            assist::ask_last_shot,
            assist::capture_stage,
            assist::send_staged_shots,
            assist::staged_count,
            assist::clear_staged,
            assist::arm_typer,
            assist::cancel_typer,
            assist::ask_about_file,
            assist::list_displays,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

/// Run blocking network work on a thread of its own.
///
/// `reqwest::blocking` builds a small runtime internally, and creating or
/// dropping one on a thread that is already inside an async runtime is a
/// documented way to panic. Tauri decides which thread a command runs on, so
/// the safe move is to not care: hand the job to a plain thread and wait for
/// the answer with a deadline. The alternative — assuming a particular thread —
/// works until the day it doesn't.
fn off_thread<T, E, F>(job: F) -> Result<T, E>
where
    T: Send + 'static,
    E: From<String> + Send + 'static,
    F: FnOnce() -> Result<T, E> + Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(job());
    });
    match rx.recv_timeout(std::time::Duration::from_secs(20)) {
        Ok(result) => result,
        // The job thread panicked or hung past the deadline. A timeout is a
        // failure like any other, so it goes back through the caller's own error
        // type rather than aborting the app.
        Err(_) => Err(E::from("the server did not answer in time".to_string())),
    }
}

/// The endpoint this build talks to.
///
/// `GHOST_BASE_URL` in `.env` wins, so one build can be pointed at a different
/// deployment without a rebuild; a bare environment variable is the fallback
/// for a shell that sets it before launching.
fn api_base(app: &AppHandle) -> String {
    let env = envfile::load(Some(assist::config_dir(app))).0;
    let override_url = env
        .base_url
        .as_ref()
        .map(|(value, _)| value.clone())
        // The process environment is checked under the new name first, then the
        // pre-rename one, so a launcher script that still exports GHOST_API_BASE
        // keeps working without the app advertising that name anywhere.
        .or_else(|| {
            std::env::var(envfile::VAR_BASE_URL)
                .or_else(|_| std::env::var(envfile::VAR_BASE_URL_OLD))
                .ok()
        });
    gate::api_base(override_url.as_deref())
}

/// What the panel is allowed to render: signed in or not, and why not.
#[derive(Serialize)]
pub struct AccessView {
    pub signed_in: bool,
    pub allowed: bool,
    /// Machine-readable reason, so the panel can tell a real sign-out from a
    /// dropped connection. `NoSession` and `Revoked` are the only two where
    /// showing the sign-in card is the honest answer; `Offline` means the
    /// session on disk is probably still fine and the screen must not be
    /// swapped out from under someone who is already signed in.
    pub reason: String,
    pub message: String,
    pub code: String,
    pub display_name: String,
    pub used_today: i64,
    pub token_limit: i64,
    pub remaining_tokens: i64,
    pub request_limit: i64,
    pub remaining_requests: i64,
    pub is_admin: bool,
}

impl AccessView {
    /// The word the panel matches on. Kept short and stable: it is compared
    /// literally on the other side of the IPC boundary.
    fn reason_of(reason: &gate::Denied) -> &'static str {
        match reason {
            gate::Denied::NoSession => "no-session",
            gate::Denied::Revoked => "revoked",
            gate::Denied::Offline(_) => "offline",
            gate::Denied::Exhausted => "exhausted",
        }
    }

    /// A verdict that comes from the last good answer rather than a fresh one.
    ///
    /// A brief network blip must not repaint the panel into the sign-in card:
    /// the token on disk is untouched, and nine times out of ten the next
    /// request works. The cached grant is reused and the message says the
    /// server could not be reached, which is a one-line hint rather than a
    /// demand to type a password again.
    fn stale(grant: &gate::Grant, why: &gate::Denied) -> Self {
        Self {
            signed_in: true,
            allowed: true,
            reason: "offline".into(),
            message: format!("Cannot reach the server right now ({}). Using the last known limits.", why.message()),
            code: grant.code.clone(),
            display_name: grant.display_name.clone(),
            used_today: grant.used_today,
            token_limit: grant.token_limit,
            remaining_tokens: grant.remaining_tokens,
            request_limit: grant.request_limit,
            remaining_requests: grant.remaining_requests,
            is_admin: grant.is_admin,
        }
    }

    fn denied(reason: &gate::Denied, signed_in: bool) -> Self {
        Self {
            signed_in,
            allowed: false,
            reason: Self::reason_of(reason).into(),
            message: reason.message(),
            code: String::new(),
            display_name: String::new(),
            used_today: 0,
            token_limit: 0,
            remaining_tokens: 0,
            request_limit: 0,
            remaining_requests: 0,
            is_admin: false,
        }
    }

    fn allowed(grant: &gate::Grant) -> Self {
        Self {
            signed_in: true,
            allowed: grant.can_ask(),
            reason: if grant.can_ask() {
                String::new()
            } else {
                "exhausted".into()
            },
            message: if grant.can_ask() {
                String::new()
            } else {
                gate::Denied::Exhausted.message()
            },
            code: grant.code.clone(),
            display_name: grant.display_name.clone(),
            used_today: grant.used_today,
            token_limit: grant.token_limit,
            remaining_tokens: grant.remaining_tokens,
            request_limit: grant.request_limit,
            remaining_requests: grant.remaining_requests,
            is_admin: grant.is_admin,
        }
    }
}

/// Ask the server whether this install still has access.
///
/// Called on launch, before every question, and by the panel when it wants to
/// draw the quota line. A revoked install is signed out locally as well, so the
/// next launch goes straight to the sign-in card instead of retrying a token
/// the server has already dropped.
pub(crate) fn refresh_access(app: &AppHandle) -> AccessView {
    let dir = assist::config_dir(app);
    let Some(session) = gate::load(&dir) else {
        if let Some(state) = app.try_state::<Access>() {
            state.set(None);
        }
        return AccessView::denied(&gate::Denied::NoSession, false);
    };

    if !gate::binding_ok(&dir, &session.code) {
        gate::clear(&dir);
        if let Some(state) = app.try_state::<Access>() {
            state.set(None);
        }
        return AccessView::denied(&gate::Denied::Revoked, false);
    }

    let base = api_base(app);
    let token = session.token.clone();
    // `Denied` is `Send`, so the server's reason survives the thread hop without
    // being flattened into a string.
    let verdict = off_thread(move || gate::check(&base, &token));

    match verdict {
        Ok(grant) => {
            if let Some(state) = app.try_state::<Access>() {
                state.set(Some(grant.clone()));
            }
            AccessView::allowed(&grant)
        }
        Err(gate::Denied::Revoked) => {
            gate::clear(&dir);
            if let Some(state) = app.try_state::<Access>() {
                state.set(None);
            }
            AccessView::denied(&gate::Denied::Revoked, false)
        }
        Err(other) => {
            // A network failure is not a sign-out. The token on disk was never
            // touched, and the usual cause is a laptop that woke up a second
            // ago or a flaky connection — not an administrator revoking the
            // account. Keep the last known grant and say the server could not
            // be reached, so the panel does not flip to the sign-in card in
            // the middle of a session.
            //
            // The cached grant is *not* trusted for a revoke: `Revoked` is
            // handled above and clears the session, so this branch only ever
            // covers the "cannot tell" case.
            match app.try_state::<Access>().and_then(|state| state.get()) {
                Some(grant) => AccessView::stale(&grant, &other),
                None => {
                    // No previous verdict to fall back on. Someone who has never
                    // had a successful check still learns why nothing works.
                    if let Some(state) = app.try_state::<Access>() {
                        state.set(None);
                    }
                    AccessView::denied(&other, true)
                }
            }
        }
    }
}

/// Whether the panel may open, and what to say when it may not.
///
/// Hits the server, because a cached verdict is exactly the thing a revoke is
/// meant to overturn.
#[tauri::command]
pub fn access_status(app: AppHandle) -> AccessView {
    refresh_access(&app)
}

/// The last verdict, without asking the server again.
///
/// Used by the panel after a route change to redraw the quota line without a
/// request of its own. `None` before the first check of the run.
#[tauri::command]
pub fn access_cached(app: AppHandle) -> Option<AccessView> {
    app.try_state::<Access>()
        .and_then(|state| state.get())
        .map(|grant| AccessView::allowed(&grant))
}

/// Sign in with a code and a password. On success the token is written to
/// `session.json` and the machine binding to `gate.json`.
#[tauri::command]
pub fn access_sign_in(app: AppHandle, code: String, password: String) -> Result<AccessView, String> {
    let code = code.trim().to_string();
    if code.is_empty() || password.is_empty() {
        return Err("Enter both the code and the password.".into());
    }

    let device = format!("{} {}", std::env::consts::OS, gate::machine_id());
    let base = api_base(&app);
    let session = off_thread(move || gate::sign_in(&base, &code, &password, &device))?;

    let dir = assist::config_dir(&app);
    gate::bind(&dir, &session.code)?;
    gate::save(&dir, &session)?;

    Ok(refresh_access(&app))
}

/// Forget this install locally. The server-side session stays until it expires
/// or the administrator drops it, which is why `access_sign_in` is the only way
/// back in.
#[tauri::command]
pub fn access_sign_out(app: AppHandle) -> AccessView {
    let dir = assist::config_dir(&app);
    gate::clear(&dir);
    if let Some(state) = app.try_state::<Access>() {
        state.set(None);
    }
    AccessView::denied(&gate::Denied::NoSession, false)
}

/// Tray icon with the actions that must stay reachable while the panel is
/// hidden — otherwise panic-hide would be a one-way door.
fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "Show panel", true, None::<&str>)?;
    let ask = MenuItem::with_id(app, "ask", "Ask about screen", true, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "Toggle panel invisibility", true, None::<&str>)?;
    // Reachable while the panel is hidden, including a run in progress.
    let cancel_type = MenuItem::with_id(app, "cancel-type", "Cancel typing", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &ask, &toggle, &cancel_type, &quit])?;

    let mut builder = TrayIconBuilder::with_id("display-helper-tray")
        .tooltip("Display Helper")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => panel::summon(app),
            "ask" => assist::run(app.clone(), String::new()),
            "toggle" => toggle_protection(app),
            "cancel-type" => {
                if let Some(typer) = app.try_state::<typer::Typer>() {
                    typer.cancel();
                    assist::notify(app, "Typing cancelled.", false);
                }
            }
            "pause-type" => {
                if let Some(typer) = app.try_state::<typer::Typer>() {
                    let paused = if typer.is_paused() {
                        typer.resume()
                    } else {
                        typer.pause()
                    };
                    assist::notify(
                        app,
                        if paused { "Typing paused. Alt+C to resume." } else { "Typing resumed." },
                        false,
                    );
                }
            }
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
        // 2 rebindable + 22 fixed, minus one because the default capture
        // hotkey and the fixed `Ctrl+Shift+S` entry are the same combination
        // and duplicates are dropped.
        assert_eq!(table.len(), 23, "got: {:?}", actions());
    }

    #[test]
    fn the_four_solver_modes_each_have_a_key() {
        let present = actions();
        for expected in ["mode-quick", "mode-debug", "mode-explain", "mode-translate"] {
            assert!(present.contains(&expected), "missing {expected} in {present:?}");
        }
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
            "stage",
            "type",
            "cancel-type",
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
