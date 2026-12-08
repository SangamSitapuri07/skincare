//! The hotkey pipeline: capture silently, ask the model, show the answer.
//!
//! Every step reports to the UI through `panel://assist` events so the panel
//! can show "capturing → thinking → answer" without the user wondering whether
//! the keypress registered. Nothing here opens a window, plays a sound, or
//! takes focus until the answer is ready to read.

use serde::Serialize;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager};

use crate::capture;
use crate::envfile;
use crate::panel;
use crate::providers;
use crate::settings::{self, StoredSettings};

/// Stage events for the panel.
pub const EVENT_ASSIST: &str = "panel://assist";

/// Ask the UI to focus the question input.
pub const EVENT_ASK_FOCUS: &str = "panel://focus-question";

/// Show or hide the panel. Sent by the single toggle hotkey so the same key
/// both raises and dismisses it.
pub const EVENT_TOGGLE: &str = "panel://toggle-panel";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistEvent {
    /// `capturing` | `thinking` | `done` | `error`
    pub stage: &'static str,
    /// Answer text, only on `done`.
    pub text: String,
    /// Provider/model that produced it, only on `done`.
    pub provider: String,
    pub model: String,
    /// Failure text, only on `error`.
    pub error: String,
    /// What was captured, e.g. the display name.
    pub source: String,
    /// Encoded screenshot size, so the user can see how much was uploaded.
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    pub latency_ms: u64,
    /// How many screenshots are staged, for the `staged` stage.
    pub count: usize,
}

impl AssistEvent {
    fn stage(stage: &'static str) -> Self {
        Self {
            stage,
            text: String::new(),
            provider: String::new(),
            model: String::new(),
            error: String::new(),
            source: String::new(),
            width: 0,
            height: 0,
            bytes: 0,
            latency_ms: 0,
            count: 0,
        }
    }
}

fn emit(app: &AppHandle, event: AssistEvent) {
    let _ = app.emit(EVENT_ASSIST, event);
}

fn emit_error(app: &AppHandle, message: String) {
    let mut event = AssistEvent::stage("error");
    event.error = message;
    emit(app, event);
}

pub(crate) fn config_dir(app: &AppHandle) -> std::path::PathBuf {
    app.path()
        .app_config_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
}

/// `.env` layered over `settings.json`, exactly as requests resolve it.
fn resolved(app: &AppHandle) -> settings::Resolved {
    let dir = config_dir(app);
    let (stored, warning) = settings::load(dir.clone());
    resolved_from(dir, stored, warning)
}

/// The provider settings for one request, with the signed-in token filled in
/// when the provider is `hosted`.
///
/// Read fresh from `session.json` on every call rather than cached: a sign-out
/// or a revocation must take effect on the *next* question, not the next launch.
fn provider_settings(app: &AppHandle) -> crate::providers::ProviderSettings {
    let dir = config_dir(app);
    let session = crate::gate::load(&dir);
    resolved(app).provider_settings_with(session.as_ref().map(|s| s.token.as_str()))
}

fn resolved_from(
    dir: std::path::PathBuf,
    stored: StoredSettings,
    warning: Option<String>,
) -> settings::Resolved {
    let (env, env_files) = envfile::load(Some(dir.clone()));
    for warning in envfile::loose_permissions(&env_files) {
        eprintln!("display-helper: {warning}");
    }
    settings::Resolved {
        stored,
        env,
        env_files,
        settings_path: settings::settings_path(dir),
        warning,
    }
}

/// Load settings from the app config directory (without the env layer).
pub fn load_settings(app: &AppHandle) -> (StoredSettings, Option<String>) {
    settings::load(config_dir(app))
}

/// Save settings from outside this module (the stealth toggles in `lib.rs`).
pub fn save_settings_for(app: &AppHandle, settings: &StoredSettings) -> Result<String, String> {
    save_settings(app, settings)
}

fn save_settings(app: &AppHandle, settings: &StoredSettings) -> Result<String, String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|e| format!("cannot locate the config directory: {e}"))?;
    let path = settings::save(dir, settings)?;
    Ok(path.display().to_string())
}

/// The whole pipeline. Safe to call from a hotkey handler: it does the slow
/// work on a background thread and never blocks the event loop.
pub fn run(app: AppHandle, question: String) {
    run_with_mode(app, question, providers::Mode::Quick)
}

/// `run`, but with a prompt mode. `Quick` is the plain screenshot-and-ask
/// path; the other modes change only the instruction, not the plumbing.
pub fn run_with_mode(app: AppHandle, question: String, mode: providers::Mode) {
    // Access is checked before a single pixel is captured. Doing it later would
    // mean an unlicensed install could still watch the screen and would only
    // fail at the network call, which looks like a bug rather than a refusal.
    let status = crate::refresh_access(&app);
    if !status.allowed {
        if let Some(window) = panel::panel(&app) {
            if !window.is_visible().unwrap_or(false) {
                panel::show_and_rehide(&window);
            }
        }
        emit_error(&app, status.message);
        return;
    }

    if let Some(window) = panel::panel(&app) {
        if !window.is_visible().unwrap_or(false) {
            panel::show_and_rehide(&window);
        }
    }

    emit(&app, AssistEvent::stage("capturing"));

    std::thread::spawn(move || {
        let resolved = resolved(&app);
        let stored = resolved.stored.clone();
        let warning = resolved.warning.clone();
        if let Some(warning) = warning {
            // Not fatal: defaults are usable, but the user should know.
            eprintln!("display-helper: {warning}");
        }

        // Remember the question so the next hotkey press repeats the same
        // intent instead of silently reverting to the generic prompt.
        if !question.trim().is_empty() && question.trim() != stored.quick_question {
            let mut remembered = stored.clone();
            remembered.quick_question = question.trim().to_string();
            if let Err(err) = save_settings(&app, &remembered) {
                eprintln!("display-helper: could not remember the question: {err}");
            }
        }

        // Hide the panel so the previous answer is not in the screenshot, then
        // restore it in every branch.
        let target = stored.capture_target.clone();
        let shot = panel::with_panel_hidden(&app, || capture::capture_screen(&target));

        let shot = match shot {
            Ok(shot) => shot,
            Err(err) => {
                emit_error(&app, err);
                return;
            }
        };

        // Cache it so the send/debug hotkeys can reuse these exact pixels
        // instead of capturing a second, possibly different, screen.
        if let Some(cache) = app.try_state::<LastShot>() {
            cache.store(&shot);
        }

        let mut capturing = AssistEvent::stage("thinking");
        capturing.source = shot.source.clone();
        capturing.width = shot.width;
        capturing.height = shot.height;
        capturing.bytes = shot.jpeg.len();
        emit(&app, capturing);

        // `ask` is blocking and runs its own HTTP runtime internally, which is
        // why this whole pipeline lives on a worker thread. Every value the
        // request uses came from `.env`, resolved a few lines above.
        let result = providers::ask(
            &provider_settings(&app),
            &shot,
            &question,
            &mode,
        );

        match result {
            Ok(answer) => {
                let mut event = AssistEvent::stage("done");
                event.text = answer.text;
                event.provider = answer.provider;
                event.model = answer.model;
                event.source = shot.source;
                event.width = shot.width;
                event.height = shot.height;
                event.bytes = shot.jpeg.len();
                event.latency_ms = answer.latency_ms;
                if let Some(cache) = app.try_state::<LastAnswer>() {
                    cache.set(&answer.text);
                }
                emit(&app, event);
                // Only grows if the answer genuinely needs the room.
                panel::ensure_height(&app, 360.0);
            }
            Err(err) => emit_error(&app, err),
        }
    });
}

/// The screenshot from the last successful capture, kept in memory only so the
/// "send to AI" and "debug code" hotkeys can work without capturing again.
///
/// Deliberately not written to disk: a screenshot of the whole screen is the
/// most sensitive thing this app ever holds, and the point of a stale-shot
/// cache is convenience, not persistence.
pub struct LastShot(Mutex<Option<capture::Shot>>);

/// The most recent answer, kept so the typer can reach it from a hotkey after
/// the panel has been dismissed. In memory only.
pub struct LastAnswer(Mutex<String>);

impl Default for LastAnswer {
    fn default() -> Self {
        Self(Mutex::new(String::new()))
    }
}

impl LastAnswer {
    pub fn set(&self, text: &str) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = text.to_string();
        }
    }

    pub fn get(&self) -> String {
        self.0.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

/// The solver mode the user last picked with `Alt+1..4`.
///
/// Kept in memory rather than `settings.json`: it is a momentary choice ("right
/// now I am reading a bug"), not a preference. Reset to `Quick` on launch so a
/// mode picked days ago cannot quietly change what the next capture does.
pub struct ActiveMode(Mutex<providers::Mode>);

impl Default for ActiveMode {
    fn default() -> Self {
        Self(Mutex::new(providers::Mode::Quick))
    }
}

impl ActiveMode {
    pub fn set(&self, mode: providers::Mode) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = mode;
        }
    }

    /// The current mode. Falls back to `Quick` if the lock is poisoned, which
    /// is the safe direction: the plain screen-reading prompt still answers.
    pub fn get(&self) -> providers::Mode {
        self.0.lock().map(|m| *m).unwrap_or_default()
    }
}

/// Screenshots staged by the user, waiting to be sent together.
///
/// Staging is explicit rather than "keep every capture": a capture hotkey
/// pressed during normal use should not silently become part of the next
/// request. Only a deliberate `Ctrl+Shift+S` sequence followed by `D` sends
/// more than one image.
pub struct StagedShots(Mutex<Vec<capture::Shot>>);

impl Default for StagedShots {
    fn default() -> Self {
        Self(Mutex::new(Vec::new()))
    }
}

impl StagedShots {
    /// Add a frame and report how many are now staged.
    ///
    /// Returns `Err` when the buffer is full so the caller can say so instead
    /// of silently dropping a frame the user believes they captured.
    pub fn push(&self, shot: capture::Shot) -> Result<usize, String> {
        let mut slot = self
            .0
            .lock()
            .map_err(|_| "the staged screenshots are unavailable".to_string())?;
        if slot.len() >= providers::MAX_IMAGES {
            return Err(format!(
                "Already holding {} screenshots, which is the limit. Send them or clear first.",
                providers::MAX_IMAGES
            ));
        }
        slot.push(shot);
        Ok(slot.len())
    }

    pub fn len(&self) -> usize {
        self.0.lock().map(|s| s.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Take everything staged, leaving the buffer empty.
    pub fn drain(&self) -> Vec<capture::Shot> {
        self.0
            .lock()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default()
    }

    pub fn clear(&self) -> usize {
        self.0.lock().map(|mut s| std::mem::take(&mut *s).len()).unwrap_or(0)
    }
}

impl Default for LastShot {
    fn default() -> Self {
        Self(Mutex::new(None))
    }
}

impl LastShot {
    pub fn store(&self, shot: &capture::Shot) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some(capture::Shot {
                jpeg: shot.jpeg.clone(),
                width: shot.width,
                height: shot.height,
                source: shot.source.clone(),
            });
        }
    }

    pub fn is_armed(&self) -> bool {
        self.0.lock().map(|s| s.is_some()).unwrap_or(false)
    }
}

/// Ask about the screenshot already on screen, without capturing again.
///
/// This is what "send to AI" and "debug code" mean: the user staged a frame
/// with Ctrl+Shift+S, looked at it, and now wants a different question against
/// the same pixels.
pub fn ask_last(app: &AppHandle, mode: providers::Mode) {
    let cached = app
        .try_state::<LastShot>()
        .and_then(|slot| slot.0.lock().ok().and_then(|s| s.clone()));

    let Some(shot) = cached else {
        emit_error(
            app,
            "Nothing captured yet. Press the capture hotkey first, then send or debug.".into(),
        );
        panel::summon(app);
        return;
    };

    let app = app.clone();
    std::thread::spawn(move || {
        let mut thinking = AssistEvent::stage("thinking");
        thinking.source = shot.source.clone();
        thinking.width = shot.width;
        thinking.height = shot.height;
        thinking.bytes = shot.jpeg.len();
        emit(&app, thinking);

        // A typed question is ignored here on purpose: these hotkeys are the
        // "no typing" path, and the mode carries the instruction.
        match providers::ask(&provider_settings(&app), &shot, "", &mode) {
            Ok(answer) => {
                let mut event = AssistEvent::stage("done");
                event.text = answer.text;
                event.provider = answer.provider;
                event.model = answer.model;
                event.source = shot.source;
                event.width = shot.width;
                event.height = shot.height;
                event.bytes = shot.jpeg.len();
                event.latency_ms = answer.latency_ms;
                emit(&app, event);
            }
            Err(err) => emit_error(&app, err),
        }
    });
}

/// Capture one frame and add it to the staging buffer, without calling the API.
///
/// This is the `Ctrl+Shift+S` behaviour: the user is collecting evidence, not
/// asking yet. The panel shows how many are held so a second press is obviously
/// a second frame rather than a retry.
pub fn stage_shot(app: &AppHandle) {
    let stored = resolved(app).stored;
    emit(app, AssistEvent::stage("capturing"));

    let app = app.clone();
    std::thread::spawn(move || {
        let target = stored.capture_target.clone();
        let shot = panel::with_panel_hidden(&app, || capture::capture_screen(&target));

        let shot = match shot {
            Ok(shot) => shot,
            Err(err) => {
                emit_error(&app, err);
                return;
            }
        };

        let Some(staged) = app.try_state::<StagedShots>() else {
            emit_error(&app, "the staging buffer is unavailable".into());
            return;
        };

        match staged.push(shot) {
            Ok(count) => {
                let mut event = AssistEvent::stage("staged");
                event.count = count;
                emit(&app, event);
            }
            Err(err) => emit_error(&app, err),
        }
    });
}

/// Send everything staged in one request.
///
/// Falls back to the single last shot when nothing was staged, so `D` still
/// behaves the way it did before staging existed.
pub fn send_staged(app: &AppHandle, question: String, mode: providers::Mode) {
    let staged = app
        .try_state::<StagedShots>()
        .map(|s| s.drain())
        .unwrap_or_default();

    let shots = if staged.is_empty() {
        let cached = app
            .try_state::<LastShot>()
            .and_then(|slot| slot.0.lock().ok().and_then(|s| s.clone()));
        match cached {
            Some(shot) => vec![shot],
            None => {
                emit_error(
                    app,
                    "Nothing captured yet. Press Ctrl+Shift+S first, then send.".into(),
                );
                panel::summon(app);
                return;
            }
        }
    } else {
        staged
    };

    let app = app.clone();
    std::thread::spawn(move || {
        // No `expect` in the live path: with `panic = "abort"` in the release
        // profile a panic here would take the whole app down, not one thread.
        let Some(first) = shots.first() else {
            emit_error(&app, "Nothing to send.".into());
            return;
        };
        let mut thinking = AssistEvent::stage("thinking");
        thinking.source = first.source.clone();
        thinking.width = first.width;
        thinking.height = first.height;
        thinking.bytes = shots.iter().map(|s| s.jpeg.len()).sum();
        emit(&app, thinking);

        match providers::ask_many(&provider_settings(&app), &shots, &question, &mode) {
            Ok(answer) => {
                let mut event = AssistEvent::stage("done");
                event.text = answer.text;
                event.provider = answer.provider;
                event.model = answer.model;
                event.source = first.source.clone();
                event.width = first.width;
                event.height = first.height;
                event.bytes = shots.iter().map(|s| s.jpeg.len()).sum();
                event.latency_ms = answer.latency_ms;
                if let Some(cache) = app.try_state::<LastAnswer>() {
                    cache.set(&answer.text);
                }
                emit(&app, event);
            }
            Err(err) => emit_error(&app, err),
        }
    });
}

/// Bring the panel up with the question field focused.
pub fn focus_question(app: &AppHandle) {
    panel::summon(app);
    let _ = app.emit(EVENT_ASK_FOCUS, ());
}

/// Ask about the screen right now, with an optional typed question.
///
/// `mode` is optional so the existing frontend call keeps working; an unknown
/// string falls back to `Quick` instead of failing the request.
#[tauri::command]
pub fn capture_and_ask(app: AppHandle, question: Option<String>, mode: Option<String>) {
    let mode = mode.as_deref().map(providers::Mode::from_id).unwrap_or_default();
    run_with_mode(app, question.unwrap_or_default(), mode);
}

/// Re-ask about the screenshot already captured, without a second capture.
#[tauri::command]
pub fn ask_last_shot(app: AppHandle, mode: Option<String>) {
    let mode = mode.as_deref().map(providers::Mode::from_id).unwrap_or_default();
    ask_last(&app, mode);
}

/// Ask about an image the user picked instead of the screen. Useful when the
/// screen is protected (DRM video) or on Wayland where silent capture fails.
#[tauri::command]
pub fn ask_about_file(app: AppHandle) {
    std::thread::spawn(move || {
        let picked = rfd::FileDialog::new()
            .add_filter("Images", &["png", "jpg", "jpeg", "webp", "bmp"])
            .pick_file();

        let Some(path) = picked else { return };

        let encoded = image::open(&path)
            .map_err(|e| format!("cannot open {}: {e}", path.display()))
            .and_then(capture::encode_for_model);
        let (jpeg, width, height) = match encoded {
            Ok(encoded) => encoded,
            Err(err) => {
                emit_error(&app, err);
                return;
            }
        };

        let shot = capture::Shot {
            jpeg,
            width,
            height,
            source: path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "image".into()),
        };

        match providers::ask(&provider_settings(&app), &shot, "", &providers::Mode::Quick) {
            Ok(answer) => {
                let mut event = AssistEvent::stage("done");
                event.text = answer.text;
                event.provider = answer.provider;
                event.model = answer.model;
                event.source = shot.source;
                event.width = shot.width;
                event.height = shot.height;
                event.bytes = shot.jpeg.len();
                event.latency_ms = answer.latency_ms;
                emit(&app, event);
            }
            Err(err) => emit_error(&app, err),
        }
    });
}

/// Capture one frame into the staging buffer (multi-screenshot mode).
#[tauri::command]
pub fn capture_stage(app: AppHandle) {
    stage_shot(&app);
}

/// Send every staged screenshot as one request. Falls back to the last capture.
#[tauri::command]
pub fn send_staged_shots(app: AppHandle, question: Option<String>, mode: Option<String>) {
    let mode = mode.as_deref().map(providers::Mode::from_id).unwrap_or_default();
    send_staged(&app, question.unwrap_or_default(), mode);
}

/// How many frames are staged, and what the ceiling is.
#[tauri::command]
pub fn staged_count(app: AppHandle) -> StagedPayload {
    let count = app
        .try_state::<crate::assist::StagedShots>()
        .map(|s| s.len())
        .unwrap_or(0);
    StagedPayload {
        count,
        max: providers::MAX_IMAGES,
    }
}

/// Throw away every staged frame.
#[tauri::command]
pub fn clear_staged(app: AppHandle) -> usize {
    app.try_state::<StagedShots>().map(|s| s.clear()).unwrap_or(0)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedPayload {
    pub count: usize,
    pub max: usize,
}

/// Arm the typer from the panel's Type button: same path as `Alt+K`.
///
/// The button arms and returns. The keypresses are caught by `hook`, which is
/// what makes one keypress produce one character. Nothing is typed by this
/// call, and nothing happens without the user pressing keys.
#[tauri::command]
pub fn arm_typer(app: AppHandle) -> Result<usize, String> {
    let text = app
        .try_state::<LastAnswer>()
        .map(|c| c.get())
        .unwrap_or_default();

    let typer = app
        .try_state::<std::sync::Arc<crate::typer::Typer>>()
        .ok_or("the typer is unavailable")?;
    let chars = typer.arm(text)?;

    // Clone before the state guard goes out of scope: the hook thread outlives
    // this call, and an `Arc` makes that safe with no lifetime argument. It is
    // the same object every command sees, so a hotkey cancel reaches the
    // session the button started.
    let shared = std::sync::Arc::clone(&typer);

    std::thread::spawn(move || crate::hook::run_session(shared));

    Ok(chars)
}

/// Cancel a pending or in-progress typing run.
#[tauri::command]
pub fn cancel_typer(app: AppHandle) {
    if let Some(typer) = app.try_state::<std::sync::Arc<crate::typer::Typer>>() {
        typer.cancel();
    }
}

/// The handle to the running app, for code that has no `AppHandle` parameter.
///
/// Exactly one caller needs this: the keyboard hook's callback, which is a
/// C-style function pointer and cannot close over anything. It is set once in
/// `setup` and never replaced.
static APP: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

/// Record the handle so [`notify_global`] can work. Called once at startup.
pub fn remember_app(app: &AppHandle) {
    let _ = APP.set(app.clone());
}

/// [`notify`] without needing a handle. A no-op before startup finishes.
pub fn notify_global(message: &str, is_error: bool) {
    if let Some(app) = APP.get() {
        notify(app, message, is_error);
    }
}

/// Show a one-line message in the panel without touching the answer.
///
/// Deliberately not a modal or an OS notification: the panel is the only UI
/// this app is allowed to open, and a notification would be captured by
/// screen recorders, which is the thing the whole design avoids.
pub fn notify(app: &AppHandle, message: &str, is_error: bool) {
    // A notice is not an answer. Sending it down the `error` stage made the
    // frontend print it into the answer pane and blank the previous answer, so
    // "Armed: 412 characters" wiped the text the user was about to type.
    let mut event = AssistEvent::stage(if is_error { "error" } else { "notice" });
    if is_error {
        event.error = message.to_string();
    } else {
        event.text = message.to_string();
    }
    emit(app, event);
}

/// Displays offered in settings and in the header.
#[tauri::command]
pub fn list_displays() -> Result<Vec<String>, String> {
    capture::list_displays()
}
