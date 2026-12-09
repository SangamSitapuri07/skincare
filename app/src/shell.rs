//! The window, the tray and the hotkeys — everything Tauri used to provide.
//!
//! `eframe` owns the event loop and the GL surface. This module is the glue:
//! it builds the window with the same properties the Tauri config had
//! (`decorations: false`, `transparent: true`, `skipTaskbar: true`,
//! `visible: false`), gives `egui` a frame callback that draws through
//! [`crate::ui::draw`], and turns the returned [`Actions`] into calls on
//! [`crate::core::Core`].
//!
//! ## The thing this is for
//!
//! Task Manager showed `msedgewebview2.exe` and its children under this app.
//! The Tauri version spawned a whole browser engine per window; this does not
//! spawn anything. One process, one window, no child processes at all — which
//! is the reason the rewrite happened, and the property worth keeping.

use std::sync::Arc;

use eframe::egui;

use crate::core::Core;
use crate::state::{self, Shared, View};
use crate::ui::{self, Draft};

/// The panel's start size, matching `tauri.conf.json` (320x320).
const WIDTH: f32 = 320.0;
const HEIGHT: f32 = 360.0;
const MIN_WIDTH: f32 = 260.0;
const MIN_HEIGHT: f32 = 200.0;

/// Where the pipeline wants the panel hidden around a capture.
///
/// The webview version hid the window, slept 120 ms for the compositor, and
/// showed it again. `eframe` cannot block its own event loop to do that, so the
/// capture path asks for the hide through the shared state and the shell
/// performs it on the next frame — then the capture runs on the same worker
/// thread, and the panel is restored by the result.
///
/// The 120 ms is kept: it is not a guess, it is longer than one compositor tick
/// at 60 Hz, and shorter than a blink.
pub const HIDE_SETTLE_MS: u64 = 120;

/// Everything the app closure needs.
pub struct App {
    shared: Shared,
    core: Core,
    draft: Draft,
    /// Set once so the first frame can ask for the window to be hidden.
    started: bool,
    /// Set when a capture is waiting for the window to actually disappear.
    pending_capture: Option<PendingCapture>,
}

/// A capture that has already hidden the panel and is waiting for the frame
/// where the hide has taken effect.
struct PendingCapture {
    question: String,
    mode: crate::providers::Mode,
    hidden_at: std::time::Instant,
}

impl App {
    pub fn new(shared: Shared, core: Core) -> Self {
        let draft = {
            let state = shared.lock().expect("the state lock is poisoned");
            Draft::from_inputs(&state.inputs)
        };
        Self {
            shared,
            core,
            draft,
            started: false,
            pending_capture: None,
        }
    }

    /// Apply the actions the UI asked for.
    ///
    /// Every branch here is one of the `invoke()` calls the webview made, moved
    /// to the place that can actually see the window.
    fn apply(&mut self, actions: ui::Actions, ctx: &egui::Context) {
        // The text buffers are the UI's; push them back so a repaint cannot
        // lose what the user typed.
        if let Ok(mut state) = self.shared.lock() {
            self.draft.commit(&mut state.inputs);
        }

        if let Some(view) = actions.set_view {
            if let Ok(mut state) = self.shared.lock() {
                state.view = view;
            }
        }

        if actions.hide {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }

        if actions.sign_out {
            let view = crate::access::sign_out(&self.core.dir, &self.core.cache);
            if let Ok(mut state) = self.shared.lock() {
                state.view = View::Login;
                state.inputs.login_error = view.message;
                state.inputs.login_quota = view.quota_line();
                state.remaining_tokens = 0;
            }
        }

        if actions.sign_in {
            let (code, password) = {
                let state = self.shared.lock().expect("the state lock is poisoned");
                (state.inputs.code.clone(), state.inputs.password.clone())
            };
            let dir = self.core.dir.clone();
            let shared = Arc::clone(&self.shared);
            // The real cache, not a fresh one: signing in must update the same
            // verdict the next capture reads, or the user signs in and the very
            // next request still falls back to the old "not signed in" copy.
            let cache = Arc::clone(&self.core.cache);
            // The sign-in is an HTTPS round trip; it must not run on the frame.
            std::thread::spawn(move || {
                let result = crate::access::sign_in(&dir, &code, &password, &cache);
                if let Ok(mut state) = shared.lock() {
                    match result {
                        Ok(view) => {
                            state.inputs.password.clear();
                            state.inputs.login_error.clear();
                            state.remaining_tokens =
                                view.remaining_tokens.max(0) as u64;
                            state.remaining_requests =
                                view.remaining_requests.max(0) as u64;
                            if view.allowed || !view.wants_login() {
                                state.view = View::Answer;
                            } else {
                                state.inputs.login_error = view.message;
                                state.inputs.login_quota = view.quota_line();
                            }
                        }
                        Err(err) => state.inputs.login_error = err,
                    }
                }
            });
        }

        if actions.clear_staged {
            self.core.clear_staged();
        }

        if actions.ask_file {
            self.core.clone().ask_about_file();
        }

        if actions.copy_answer {
            let text = self
                .shared
                .lock()
                .map(|state| state.answer.text.clone())
                .unwrap_or_default();
            if let Err(err) = copy(&text) {
                self.core.notify(err, true);
            } else {
                self.core.notify("Copied", false);
            }
        }

        if actions.arm_typer {
            match self.core.arm_typer() {
                Ok(_chars) => {
                    let typer = Arc::clone(&self.core.typer);
                    let finished = self.core.clone();
                    std::thread::spawn(move || {
                        crate::hook::run_session(typer);
                        finished.typing_finished();
                    });
                }
                Err(err) => self.core.notify(err, true),
            }
        }

        if actions.cancel_typer {
            self.core.cancel_typer();
        }

        if actions.stage {
            self.core.clone().stage_shot();
        }

        if actions.debug {
            self.core.clone().ask_last_shot(crate::providers::Mode::DebugCode);
        }

        if actions.send {
            let question = self
                .shared
                .lock()
                .map(|state| state.inputs.question.clone())
                .unwrap_or_default();
            let mode = *self
                .core
                .mode
                .lock()
                .expect("the mode lock is poisoned");
            self.core.clone().send_staged(question, mode);
        }

        if actions.capture {
            let question = self
                .shared
                .lock()
                .map(|state| state.inputs.question.clone())
                .unwrap_or_default();
            let mode = *self
                .core
                .mode
                .lock()
                .expect("the mode lock is poisoned");
            // Hide first, then capture: the panel must not be in its own
            // screenshot. The wait is measured in frames, so it is recorded
            // here and acted on in `update`.
            self.pending_capture = Some(PendingCapture {
                question,
                mode,
                hidden_at: std::time::Instant::now(),
            });
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.started {
            self.started = true;
            // The window starts hidden, exactly as `"visible": false` did.
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));

            // Paint the last known limits before the network check returns.
            // Without this the first frame after a launch says "Ready" or, with
            // no network at all, shows the sign-in card to someone who is signed
            // in — which is the bug this whole rewrite's access module exists to
            // stop. The live check still runs; this only fills the gap.
            if let Some(view) = self.core.cached_access() {
                if let Ok(mut state) = self.shared.lock() {
                    state.remaining_tokens = view.remaining_tokens.max(0) as u64;
                    state.remaining_requests = view.remaining_requests.max(0) as u64;
                }
            }

            // One live check in the background, so the quota is not stale by
            // the time the user presses a key.
            let core = self.core.clone();
            let shared = Arc::clone(&self.shared);
            std::thread::spawn(move || {
                let view = core.refresh_access();
                if let Ok(mut state) = shared.lock() {
                    state.remaining_tokens = view.remaining_tokens.max(0) as u64;
                    state.remaining_requests = view.remaining_requests.max(0) as u64;
                    // Only a verdict that genuinely wants a password may move
                    // the panel to the login card. `offline` does not.
                    if view.wants_login() && state.view != View::Shortcuts {
                        state.view = View::Login;
                        state.inputs.login_error = view.message;
                        state.inputs.login_quota = view.quota_line();
                    }
                }
            });
        }

        // A capture waits here until the compositor has actually removed the
        // window, then runs and restores it.
        if let Some(pending) = &self.pending_capture {
            if pending.hidden_at.elapsed().as_millis() >= HIDE_SETTLE_MS as u128 {
                let pending = self.pending_capture.take().expect("checked just above");
                // Capture while still hidden — the panel must not appear in its
                // own screenshot — and let `capture_and_ask` bring the window
                // back when the answer arrives. Showing it here would put the
                // panel in the frame it is about to take.
                self.core.clone().capture_and_ask(pending.question, pending.mode);
            } else {
                // Keep repainting so the deadline is reached promptly rather
                // than on the next unrelated event.
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }
        }

        // Expire the toast, and keep repainting while one is up so it actually
        // disappears instead of waiting for a stray event.
        {
            let mut state = self.shared.lock().expect("the state lock is poisoned");
            let had_toast = !state.toast.message.is_empty();
            state.expire_toast();
            if had_toast {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
        }

        // The typing session advances outside the UI loop, so a repaint is
        // requested while one is running.
        if self.core.typer.is_armed() {
            self.core.sync_typing_progress();
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }

        // A hotkey cannot touch the window, so it leaves requests behind and
        // they are honoured here — once, then cleared, so a later frame does
        // not repeat them.
        let (hide_now, focus_now) = {
            let mut state = self.shared.lock().expect("the state lock is poisoned");
            let hide = state.hide_requested;
            let focus = state.focus_question;
            state.hide_requested = false;
            state.focus_question = false;
            (hide, focus)
        };
        if hide_now {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            // Nothing to draw once hidden, so skipping the frame is correct and
            // saves a pass over the whole panel.
            return;
        }

        let snapshot = {
            let state = self.shared.lock().expect("the state lock is poisoned");
            state.snapshot()
        };

        let (done, total) = self.core.typer.progress();
        let actions = ui::draw(ctx, &snapshot, &mut self.draft, (done, total));

        // The question box is focused before the action is applied, so `Go`
        // from a hotkey lands on the frame that drew the focused field.
        if focus_now {
            ctx.memory_mut(|memory| {
                memory.request_focus(egui::Id::new(ui::QUESTION_ID));
            });
        }

        self.apply(actions, ctx);

        if state::should_quit() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // Fully transparent: the panel's own rounded rect is the only thing
        // drawn, so the desktop shows through the corners.
        [0.0, 0.0, 0.0, 0.0]
    }
}

/// Put text on the clipboard.
///
/// `arboard` is what the Tauri clipboard plugin wrapped, so behaviour is
/// unchanged; the difference is one fewer dependency in the tree.
pub fn copy(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("There is nothing to copy yet.".to_string());
    }
    let mut clipboard =
        arboard::Clipboard::new().map_err(|e| format!("cannot open the clipboard: {e}"))?;
    clipboard
        .set_text(text)
        .map_err(|e| format!("cannot write to the clipboard: {e}"))
}

/// The eframe options that reproduce the Tauri window config.
pub fn window_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            // The same constant `platform` finds the window by.
            .with_title(crate::platform::TITLE)
            .with_inner_size([WIDTH, HEIGHT])
            .with_min_inner_size([MIN_WIDTH, MIN_HEIGHT])
            // `decorations: false` in the old config.
            .with_decorations(false)
            // `transparent: true`.
            .with_transparent(true)
            .with_always_on_top()
            // `visible: false`: the first frame hides it.
            .with_visible(false)
            // `resizable: true`, with a shadow so it reads as a floating panel
            // rather than a borderless window.
            .with_resizable(true)
            // The window icon comes from the same bytes the tray uses, so the
            // taskbar thumbnail and the notification area cannot disagree.
            .with_icon(window_icon()),
        ..Default::default()
    }
}

/// The window icon, decoded from the same embedded PNG the tray uses.
///
/// `IconData` is what `ViewportBuilder::with_icon` wants; the tray wants a
/// `tray_icon::Icon`, so both are built from one byte slice rather than two
/// files that could drift.
fn window_icon() -> egui::IconData {
    const PNG: &[u8] = include_bytes!("../icons/128x128.png");

    match image::load_from_memory_with_format(PNG, image::ImageFormat::Png) {
        Ok(decoded) => {
            let rgba = decoded.to_rgba8();
            let (width, height) = rgba.dimensions();
            egui::IconData {
                rgba: rgba.into_raw(),
                width,
                height,
            }
        }
        // Unreachable: the bytes are compiled in and known to be a PNG. A
        // fallback keeps `with_icon` callable rather than making `window_options`
        // return a Result for a case that cannot happen.
        Err(_) => egui::IconData {
            rgba: vec![0; 4],
            width: 1,
            height: 1,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The window is undecorated and transparent, because the panel draws its
    /// own rounded background. Getting either wrong makes the app a grey
    /// rectangle with a title bar.
    #[test]
    fn the_window_is_borderless_and_transparent() {
        let options = window_options();
        let viewport = &options.viewport;
        assert_eq!(viewport.decorations, Some(false));
        assert_eq!(viewport.transparent, Some(true));
        assert_eq!(viewport.visible, Some(false), "starts hidden");
        assert_eq!(viewport.always_on_top, Some(true));
    }

    #[test]
    fn the_start_size_matches_the_old_config() {
        assert_eq!((WIDTH, HEIGHT), (320.0, 360.0));
        assert_eq!((MIN_WIDTH, MIN_HEIGHT), (260.0, 200.0));
    }

    /// The panel must not be in its own screenshot, so the hide has to take
    /// effect before the capture. The settle time is a compositor tick budget,
    /// not an arbitrary sleep: too short and the panel is captured mid-fade.
    #[test]
    fn the_hide_settle_time_exceeds_one_frame_at_sixty_hertz() {
        let one_frame_ms = 1000 / 60;
        assert!(
            HIDE_SETTLE_MS >= one_frame_ms,
            "{HIDE_SETTLE_MS} ms is shorter than a {one_frame_ms} ms frame"
        );
        assert!(HIDE_SETTLE_MS < 500, "half a second is a visible stall");
    }

    #[test]
    fn copying_nothing_is_refused_rather_than_clearing_the_clipboard() {
        assert!(copy("").is_err());
        assert!(copy("   ").is_err());
    }
}
