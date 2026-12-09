//! The application, with no window in it.
//!
//! Every piece of behaviour lives here: sign-in, capture, ask, stage, type,
//! protect, hide. The UI is a thin drawing loop that calls these methods and
//! reads [`crate::state::Snapshot`]; it owns no logic and no state of its own.
//!
//! That split is why replacing the webview with `egui` did not mean rewriting
//! the app. `capture`, `gate`, `providers`, `settings`, `envfile` and `typer`
//! were already UI-agnostic; the only thing that changed is what was calling
//! them.
//!
//! ## Threading
//!
//! `Core` is behind a `Mutex` in [`crate::state::Shared`]. Methods here are
//! cheap and never block on the network: anything slow moves to a worker thread
//! that takes the lock only to write a result. The UI draws at 60 Hz, so a
//! method that waited on HTTP would freeze the panel — the one thing the whole
//! design is trying not to do.

use std::sync::Arc;

use crate::capture;
use crate::gate;
use crate::providers;
use crate::settings::{self, StoredSettings};
use crate::state::{Answer, Shared, Stage, View};
use crate::typer;

/// The process-wide handles a worker thread needs.
///
/// Cloned into every spawned task so a result can be written back without the
/// worker holding a lock across the network call.
#[derive(Clone)]
pub struct Core {
    pub state: Shared,
    /// The config directory, resolved once at startup.
    pub dir: std::path::PathBuf,
    pub typer: Arc<typer::Typer>,
    /// The last answer, for the Type path. Separate from the display copy so a
    /// notice cannot overwrite what will be typed.
    pub last_answer: Arc<std::sync::Mutex<String>>,
    /// The last screenshot, so Send and Debug reuse these pixels instead of
    /// capturing a second, possibly different, screen.
    pub last_shot: Arc<std::sync::Mutex<Option<capture::Shot>>>,
    /// Screenshots staged for a multi-shot question.
    pub staged: Arc<std::sync::Mutex<Vec<capture::Shot>>>,
    /// The mode chosen with Alt+1..4.
    pub mode: Arc<std::sync::Mutex<providers::Mode>>,
    /// The last access verdict, so an offline read can fall back to it rather
    /// than repainting the panel into the sign-in card.
    pub cache: std::sync::Arc<crate::access::Cache>,
}

impl Core {
    pub fn new(state: Shared, dir: std::path::PathBuf) -> Self {
        Self {
            state,
            dir,
            typer: Arc::new(typer::Typer::default()),
            last_answer: Arc::new(std::sync::Mutex::new(String::new())),
            last_shot: Arc::new(std::sync::Mutex::new(None)),
            staged: Arc::new(std::sync::Mutex::new(Vec::new())),
            mode: Arc::new(std::sync::Mutex::new(providers::Mode::Quick)),
            cache: std::sync::Arc::new(crate::access::Cache::default()),
        }
    }

    // -----------------------------------------------------------------------
    // reading state
    // -----------------------------------------------------------------------

    /// `.env` layered over `settings.json`, exactly as a request resolves it.
    pub fn resolved(&self) -> settings::Resolved {
        let (stored, warning) = settings::load(self.dir.clone());
        let (env, env_files) = crate::envfile::load(Some(self.dir.clone()));
        for warning in crate::envfile::loose_permissions(&env_files) {
            eprintln!("display-helper: {warning}");
        }
        settings::Resolved {
            stored,
            env,
            env_files,
            settings_path: settings::settings_path(self.dir.clone()),
            warning,
        }
    }

    pub fn stored(&self) -> StoredSettings {
        settings::load(self.dir.clone()).0
    }

    pub fn save(&self, stored: &StoredSettings) -> Result<(), String> {
        settings::save(self.dir.clone(), stored).map(|_| ())
    }

    /// The answer text the Type path would type.
    pub fn last_answer_text(&self) -> String {
        self.last_answer
            .lock()
            .map(|slot| slot.clone())
            .unwrap_or_default()
    }

    /// Write to the toast line. Takes the lock itself so callers outside the
    /// state lock (worker threads) can report without one.
    pub fn notify(&self, message: impl Into<String>, is_error: bool) {
        if let Ok(mut state) = self.state.lock() {
            state.toast(message, is_error);
        }
    }

    /// Set the stage and let the UI repaint.
    pub fn set_stage(&self, stage: Stage) {
        if let Ok(mut state) = self.state.lock() {
            state.stage = stage;
        }
    }

    // -----------------------------------------------------------------------
    // access
    // -----------------------------------------------------------------------

    /// Ask the server whether this install may ask a question.
    ///
    /// Reads the cached verdict first so a launch with no network still works.
    /// Slow on purpose: the gate client has its own timeout, and this is called
    /// from a worker thread.
    pub fn refresh_access(&self) -> crate::access::AccessView {
        crate::access::refresh_with(&self.dir, &self.cache)
    }

    /// The verdict from the last check, without touching the network.
    pub fn cached_access(&self) -> Option<crate::access::AccessView> {
        crate::access::cached_with(&self.cache)
    }

    // -----------------------------------------------------------------------
    // the pipeline
    // -----------------------------------------------------------------------

    /// Capture, ask, and show the answer. Returns immediately.
    pub fn capture_and_ask(self, question: String, mode: providers::Mode) {
        let gate = self.refresh_access();
        if !gate.allowed {
            self.set_stage(Stage::Error);
            if let Ok(mut state) = self.state.lock() {
                state.answer.text.clear();
                state.answer.error = gate.message.clone();
                // A refusal is a sign-in prompt, not a transient error.
                if gate.reason != "offline" {
                    state.view = View::Login;
                }
                state.inputs.login_error = gate.message;
            }
            return;
        }

        self.set_stage(Stage::Capturing);

        std::thread::spawn(move || {
            let resolved = self.resolved();
            let stored = resolved.stored.clone();
            if let Some(warning) = resolved.warning.clone() {
                eprintln!("display-helper: {warning}");
            }

            // Remember the question so the next hotkey repeats the same intent.
            let trimmed = question.trim().to_string();
            if !trimmed.is_empty() && trimmed != stored.quick_question {
                let mut remembered = stored.clone();
                remembered.quick_question = trimmed.clone();
                if let Err(err) = self.save(&remembered) {
                    eprintln!("display-helper: could not remember the question: {err}");
                }
            }

            // The panel hides itself around the capture: see `ui::hide_around`.
            let shot = match capture::capture_screen(&stored.capture_target) {
                Ok(shot) => shot,
                Err(err) => {
                    self.fail(err);
                    return;
                }
            };

            if let Ok(mut slot) = self.last_shot.lock() {
                *slot = Some(shot.clone());
            }

            self.set_stage(Stage::Thinking);
            if let Ok(mut state) = self.state.lock() {
                state.answer.source = shot.source.clone();
                state.answer.bytes = shot.jpeg.len();
            }

            let result = providers::ask(&self.provider_settings(), &shot, &question, &mode);

            self.finish(result, &shot);
        });
    }

    /// Send the last shot again with a different instruction.
    pub fn ask_last_shot(self, mode: providers::Mode) {
        self.set_stage(Stage::Thinking);
        std::thread::spawn(move || {
            let shot = match self.last_shot.lock().ok().and_then(|slot| slot.clone()) {
                Some(shot) => shot,
                None => {
                    self.fail("Nothing captured yet. Press Ctrl+Shift+S first.".to_string());
                    return;
                }
            };
            let stored = self.stored();
            let result =
                providers::ask(&self.provider_settings(), &shot, &stored.quick_question, &mode);
            self.finish(result, &shot);
        });
    }

    /// Add one screenshot to the staging buffer without asking yet.
    pub fn stage_shot(self) {
        self.set_stage(Stage::Capturing);
        std::thread::spawn(move || {
            let stored = self.stored();
            let shot = match capture::capture_screen(&stored.capture_target) {
                Ok(shot) => shot,
                Err(err) => {
                    self.fail(err);
                    return;
                }
            };

            let max = providers::MAX_IMAGES;
            let mut count = 0;
            if let Ok(mut slot) = self.staged.lock() {
                if slot.len() >= max {
                    slot.remove(0);
                }
                slot.push(shot);
                count = slot.len();
            }

            if let Ok(mut state) = self.state.lock() {
                state.stage = Stage::Staged;
                state.staged = (count, max);
            }
            self.notify(format!("Screenshot {count} staged"), false);
        });
    }

    /// Ask about everything staged in one request.
    pub fn send_staged(self, question: String, mode: providers::Mode) {
        self.set_stage(Stage::Thinking);
        std::thread::spawn(move || {
            let shots = match self.staged.lock() {
                Ok(mut slot) => std::mem::take(&mut *slot),
                Err(_) => Vec::new(),
            };
            let shots = if shots.is_empty() {
                match self.last_shot.lock().ok().and_then(|slot| slot.clone()) {
                    Some(shot) => vec![shot],
                    None => {
                        self.fail("Nothing captured yet. Press Ctrl+Shift+S first.".to_string());
                        return;
                    }
                }
            } else {
                shots
            };

            if let Ok(mut state) = self.state.lock() {
                state.staged = (0, providers::MAX_IMAGES);
            }

            let result = providers::ask_many(
                &self.provider_settings(),
                &shots,
                &question,
                &mode,
            );

            let source = shots
                .first()
                .map(|shot| shot.source.clone())
                .unwrap_or_default();
            let bytes: usize = shots.iter().map(|shot| shot.jpeg.len()).sum();
            self.finish_with_source(result, source, bytes);
        });
    }

    /// Pick an image file and ask about it instead of the screen.
    ///
    /// The file dialog is a native modal, so this has to run on a worker
    /// thread: opening one from the UI loop would block the frame it was
    /// called from, and the panel would freeze behind its own dialog.
    pub fn ask_about_file(self) {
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
                    self.fail(err);
                    return;
                }
            };

            let shot = capture::Shot {
                jpeg,
                width,
                height,
                source: path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| "image".into()),
            };

            if let Ok(mut slot) = self.last_shot.lock() {
                *slot = Some(shot.clone());
            }

            self.set_stage(Stage::Thinking);
            let result =
                providers::ask(&self.provider_settings(), &shot, "", &providers::Mode::Quick);
            self.finish(result, &shot);
        });
    }

    /// Drop the staged buffer.
    pub fn clear_staged(&self) -> usize {
        let had = self
            .staged
            .lock()
            .map(|mut slot| std::mem::take(&mut *slot).len())
            .unwrap_or(0);
        if let Ok(mut state) = self.state.lock() {
            state.staged = (0, providers::MAX_IMAGES);
            if state.stage == Stage::Staged {
                state.stage = Stage::Idle;
            }
        }
        had
    }

    /// Provider settings with the signed-in token in the key slot.
    pub fn provider_settings(&self) -> providers::ProviderSettings {
        let resolved = self.resolved();
        let session = gate::load(&self.dir);
        let mut settings = resolved.provider_settings();
        if settings.provider == "hosted" {
            if let Some(session) = session {
                settings.api_key = session.token;
            }
        }
        settings
    }

    // -----------------------------------------------------------------------
    // results
    // -----------------------------------------------------------------------

    fn finish(&self, result: Result<providers::Answer, String>, shot: &capture::Shot) {
        self.finish_with_source(result, shot.source.clone(), shot.jpeg.len());
    }

    fn finish_with_source(
        &self,
        result: Result<providers::Answer, String>,
        source: String,
        bytes: usize,
    ) {
        match result {
            Ok(answer) => {
                if let Ok(mut slot) = self.last_answer.lock() {
                    *slot = answer.text.clone();
                }
                self.reveal();
                if let Ok(mut state) = self.state.lock() {
                    state.stage = Stage::Done;
                    state.view = View::Answer;
                    state.answer = Answer {
                        text: answer.text,
                        error: String::new(),
                        source,
                        provider: answer.provider,
                        model: answer.model,
                        latency_ms: answer.latency_ms,
                        bytes,
                    };
                }
            }
            Err(err) => self.fail(err),
        }
    }

    fn fail(&self, message: String) {
        if let Ok(mut state) = self.state.lock() {
            state.stage = Stage::Error;
            state.answer.text.clear();
            state.answer.error = message;
        }
        // A failure after a hidden capture would otherwise leave the user with
        // a window they cannot see and an error they cannot read.
        self.reveal();
    }

    /// Bring the panel back after a capture hid it.
    ///
    /// Doing this from the worker thread rather than the UI loop is deliberate:
    /// the panel is hidden for the whole request, and the answer is ready at a
    /// different time than the next frame. Asking the OS directly means the
    /// window comes back the instant there is something to show.
    fn reveal(&self) {
        crate::platform::toggle_or_show(false);
    }

    // -----------------------------------------------------------------------
    // typing
    // -----------------------------------------------------------------------

    /// Arm a session where each keypress types one character.
    pub fn arm_typer(&self) -> Result<usize, String> {
        let text = self.last_answer_text();
        let chars = self.typer.arm(text)?;

        if let Ok(mut state) = self.state.lock() {
            state.armed = true;
            state.typed = (0, chars);
        }

        self.notify(
            format!("Armed: {chars} characters. Each key you press types one."),
            false,
        );
        Ok(chars)
    }

    pub fn cancel_typer(&self) {
        self.typer.cancel();
        if let Ok(mut state) = self.state.lock() {
            state.armed = false;
            state.typed = (0, 0);
        }
        self.notify("Typing cancelled.", false);
    }

    /// A typing session ended, so clear the armed marker.
    ///
    /// Called when the hook returns, which happens on exhaustion, `Ctrl+Shift+X`,
    /// or the idle deadline. Without this the panel keeps showing "Armed 12 of
    /// 40" for a session that has already ended.
    pub fn typing_finished(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.armed = false;
            state.typed = (0, 0);
        }
    }

    /// The armed counter, pulled from the typer so a keypress updates it.
    pub fn sync_typing_progress(&self) {
        let (done, total) = self.typer.progress();
        if let Ok(mut state) = self.state.lock() {
            state.typed = (done, total);
            state.armed = self.typer.is_armed();
        }
    }
}
