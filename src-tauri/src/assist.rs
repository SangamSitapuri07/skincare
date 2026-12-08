//! The hotkey pipeline: capture silently, ask the model, show the answer.
//!
//! Every step reports to the UI through `ghost://assist` events so the panel
//! can show "capturing → thinking → answer" without the user wondering whether
//! the keypress registered. Nothing here opens a window, plays a sound, or
//! takes focus until the answer is ready to read.

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::capture;
use crate::envfile;
use crate::panel;
use crate::providers;
use crate::settings::{self, StoredSettings};

/// Stage events for the panel.
pub const EVENT_ASSIST: &str = "ghost://assist";

/// Ask the UI to focus the question input.
pub const EVENT_ASK_FOCUS: &str = "ghost://focus-question";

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

fn config_dir(app: &AppHandle) -> std::path::PathBuf {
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

fn resolved_from(
    dir: std::path::PathBuf,
    stored: StoredSettings,
    warning: Option<String>,
) -> settings::Resolved {
    let (env, env_files) = envfile::load(Some(dir.clone()));
    let env_paths = envfile::search_paths(Some(dir.clone()));
    for warning in envfile::loose_permissions(&env_files) {
        eprintln!("ghost-panel: {warning}");
    }
    settings::Resolved {
        stored,
        env,
        env_files,
        env_paths,
        settings_path: settings::settings_path(dir),
        warning,
    }
}

/// Load settings from the app config directory (without the env layer).
pub fn load_settings(app: &AppHandle) -> (StoredSettings, Option<String>) {
    settings::load(config_dir(app))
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
    if let Some(window) = panel::panel(&app) {
        if !window.is_visible().unwrap_or(false) {
            let _ = window.show();
        }
    }

    emit(&app, AssistEvent::stage("capturing"));

    std::thread::spawn(move || {
        let resolved = resolved(&app);
        let stored = resolved.stored.clone();
        let warning = resolved.warning.clone();
        if let Some(warning) = warning {
            // Not fatal: defaults are usable, but the user should know.
            eprintln!("ghost-panel: {warning}");
        }

        // Remember the question so the next hotkey press repeats the same
        // intent instead of silently reverting to the generic prompt.
        if !question.trim().is_empty() && question.trim() != stored.quick_question {
            let mut remembered = stored.clone();
            remembered.quick_question = question.trim().to_string();
            if let Err(err) = save_settings(&app, &remembered) {
                eprintln!("ghost-panel: could not remember the question: {err}");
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

        let mut capturing = AssistEvent::stage("thinking");
        capturing.source = shot.source.clone();
        capturing.width = shot.width;
        capturing.height = shot.height;
        capturing.bytes = shot.jpeg.len();
        emit(&app, capturing);

        // `ask` is blocking and runs its own HTTP runtime internally, which is
        // why this whole pipeline lives on a worker thread. `with_env` applies
        // the .env key/model override.
        let result = providers::ask(
            &resolved.provider_settings(),
            &shot,
            &question,
            &providers::Mode::Quick,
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
                emit(&app, event);
                panel::ensure_height(&app, 520.0);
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

/// Save a settings patch and report the new public view.
#[tauri::command]
pub(crate) fn update_settings(
    app: AppHandle,
    patch: settings::SettingsPatch,
) -> Result<settings::PublicSettings, String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|e| format!("cannot locate the config directory: {e}"))?;

    let (current, _) = settings::load(dir.clone());
    let updated = settings::apply(current, patch);
    save_settings(&app, &updated)?;

    Ok(resolved_from(dir, updated, None).public())
}

/// The current settings, key-free, including where the key came from.
#[tauri::command]
pub fn get_settings(app: AppHandle) -> settings::PublicSettings {
    let resolved = resolved(&app);
    resolved.public()
}

/// Re-read `.env` without restarting, so editing the file is enough to pick up
/// a new key. Returns the same view as `get_settings`.
#[tauri::command]
pub fn reload_env(app: AppHandle) -> settings::PublicSettings {
    let resolved = resolved(&app);
    resolved.public()
}

/// Ask about the screen right now, with an optional typed question.
#[tauri::command]
pub fn capture_and_ask(app: AppHandle, question: Option<String>) {
    run(app, question.unwrap_or_default());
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

        let resolved = resolved(&app);
        match providers::ask(&resolved.provider_settings(), &shot, "", &providers::Mode::Quick) {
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

/// Displays offered in settings and in the header.
#[tauri::command]
pub fn list_displays() -> Result<Vec<String>, String> {
    capture::list_displays()
}
