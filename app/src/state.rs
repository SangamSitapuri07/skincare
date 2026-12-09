//! The application state that the UI reads and the pipeline writes.
//!
//! This is the seam between the two halves of the app. Everything below
//! `capture`, `gate`, `providers` and `typer` is plain Rust that knows nothing
//! about windows; everything in `ui` knows nothing about HTTP. They meet here,
//! and the only rule is that a background thread never touches these fields
//! without taking the lock.
//!
//! `egui` repaints on its own schedule, so the UI reads the current snapshot
//! every frame rather than being pushed events. That replaces the sixty-odd
//! `panel://` event emissions the webview version needed, and it removes a
//! whole class of bug: a dropped event can no longer leave the panel showing
//! "Capturing…" forever.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Which screen the panel is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum View {
    /// The answer, or the placeholder before the first answer.
    #[default]
    Answer,
    /// The hotkey list, opened with `Alt+H`.
    Shortcuts,
    /// The sign-in card, shown when the server says this install has no access.
    Login,
}

/// Where the capture/ask pipeline currently is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stage {
    #[default]
    Idle,
    Capturing,
    Thinking,
    Staged,
    Done,
    Error,
}

impl Stage {
    /// True while a request is in flight, which disables the inputs.
    pub fn is_busy(self) -> bool {
        matches!(self, Stage::Capturing | Stage::Thinking)
    }
}

/// The last thing the pipeline said, in the shape the panel draws.
#[derive(Debug, Clone, Default)]
pub struct Answer {
    pub text: String,
    pub error: String,
    /// Which display or window was captured, for the footer.
    pub source: String,
    pub provider: String,
    pub model: String,
    pub latency_ms: u64,
    pub bytes: usize,
}

/// One line of transient feedback — the toast.
#[derive(Debug, Clone, Default)]
pub struct Toast {
    pub message: String,
    pub is_error: bool,
    /// `None` means "show it until something replaces it".
    pub set_at: Option<std::time::Instant>,
}

impl Toast {
    /// How long a toast stays up. The webview version used 2400 ms; keeping it
    /// identical means the feel does not change with the rewrite.
    pub const LIFETIME: std::time::Duration = std::time::Duration::from_millis(2400);

    fn visible(&self) -> bool {
        if self.message.is_empty() {
            return false;
        }
        match self.set_at {
            Some(at) => at.elapsed() < Self::LIFETIME,
            None => true,
        }
    }

    fn clear_if_expired(&mut self) {
        if self.set_at.map(|at| at.elapsed() >= Self::LIFETIME).unwrap_or(false) {
            self.message.clear();
            self.set_at = None;
        }
    }
}

/// The question box contents and the sign-in fields, kept here rather than in
/// the UI so a repaint cannot lose what the user typed.
#[derive(Debug, Clone, Default)]
pub struct Inputs {
    pub question: String,
    pub code: String,
    pub password: String,
    /// Set by the sign-in path when a field is wrong, so the card can say why.
    pub login_error: String,
    /// Shown under the sign-in fields: today's quota, if signed in.
    pub login_quota: String,
}

/// The whole app, in one lockable value.
///
/// Deliberately one struct rather than several mutexes: the panel draws a
/// consistent picture, and two locks that must agree are a deadlock waiting to
/// be written by whoever touches this next.
#[derive(Debug, Default)]
pub struct State {
    pub view: View,
    pub stage: Stage,
    pub answer: Answer,
    pub toast: Toast,
    pub inputs: Inputs,
    pub armed: bool,
    /// Characters typed of characters total, for the armed counter.
    pub typed: (usize, usize),
    /// Days' quota from the last server reply.
    pub remaining_tokens: u64,
    pub remaining_requests: u64,
    /// How many screenshots are staged, and the ceiling.
    pub staged: (usize, usize),
    pub dim: bool,
    pub protection: bool,
    /// Set when the panel should ask egui for the question box focus.
    pub focus_question: bool,
    /// Set when the window should be hidden, cleared once the shell has done
    /// it. A hotkey cannot hide a window it does not own, so it leaves this
    /// behind and the UI loop acts on it.
    pub hide_requested: bool,
}

impl State {
    /// A copy the UI can hold while it draws, taken under the lock.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            view: self.view,
            stage: self.stage,
            answer: self.answer.clone(),
            toast: self.toast.clone(),
            inputs: self.inputs.clone(),
            armed: self.armed,
            typed: self.typed,
            remaining_tokens: self.remaining_tokens,
            remaining_requests: self.remaining_requests,
            staged: self.staged,
            dim: self.dim,
            protection: self.protection,
        }
    }
}

/// A point-in-time copy of the state for one frame of drawing.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub view: View,
    pub stage: Stage,
    pub answer: Answer,
    pub toast: Toast,
    pub inputs: Inputs,
    pub armed: bool,
    pub typed: (usize, usize),
    pub remaining_tokens: u64,
    pub remaining_requests: u64,
    pub staged: (usize, usize),
    pub dim: bool,
    pub protection: bool,
}

impl Snapshot {
    /// The line the header shows. Kept in one function so the panel and the
    /// tray tooltip cannot drift apart.
    pub fn status_line(&self) -> String {
        if self.armed {
            return format!("Armed: {} of {} chars", self.typed.0, self.typed.1);
        }
        match self.stage {
            Stage::Idle => {
                if self.remaining_tokens > 0 {
                    format!("{} tokens left today", self.remaining_tokens)
                } else {
                    "Ready".to_string()
                }
            }
            Stage::Capturing => "Capturing…".to_string(),
            Stage::Thinking => "Thinking…".to_string(),
            Stage::Staged => format!("{} staged", self.staged.0),
            Stage::Done => "Done".to_string(),
            Stage::Error => "Could not answer".to_string(),
        }
    }

    /// True when the toast has not expired yet.
    pub fn toast_visible(&self) -> bool {
        self.toast.visible()
    }
}

/// The shared handle every thread holds.
pub type Shared = Arc<Mutex<State>>;

/// Build the one state value the process uses.
pub fn shared() -> Shared {
    Arc::new(Mutex::new(State::default()))
}

/// Set by the tray's Quit item and by `Ctrl+Shift+Q`.
///
/// A plain atomic rather than a field in [`State`]: the UI loop checks it every
/// frame, and taking the state lock to ask "should I exit" would make quitting
/// wait behind a slow network reply.
pub static QUIT: AtomicBool = AtomicBool::new(false);

pub fn request_quit() {
    QUIT.store(true, Ordering::SeqCst);
}

pub fn should_quit() -> bool {
    QUIT.load(Ordering::SeqCst)
}

impl State {
    /// Show a transient message. The UI clears it after its lifetime.
    pub fn toast(&mut self, message: impl Into<String>, is_error: bool) {
        self.toast = Toast {
            message: message.into(),
            is_error,
            set_at: Some(std::time::Instant::now()),
        };
    }

    /// Clear an expired toast so the string does not sit in memory forever.
    pub fn expire_toast(&mut self) {
        self.toast.clear_if_expired();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_state_shows_the_answer_view_and_nothing_else() {
        let state = State::default();
        assert_eq!(state.view, View::Answer);
        assert_eq!(state.stage, Stage::Idle);
        assert!(!state.armed);
        assert!(state.toast.message.is_empty());
    }

    #[test]
    fn busy_is_only_the_two_stages_that_are_waiting_on_the_network() {
        assert!(Stage::Capturing.is_busy());
        assert!(Stage::Thinking.is_busy());
        for other in [Stage::Idle, Stage::Staged, Stage::Done, Stage::Error] {
            assert!(!other.is_busy(), "{other:?} must not block the inputs");
        }
    }

    /// The header is the one place the state becomes words, so it has to
    /// prefer the armed counter over the stage — a run in progress and an armed
    /// session can coexist, and the armed number is what changes per keypress.
    #[test]
    fn the_status_line_puts_the_armed_counter_first() {
        let mut snapshot = Snapshot::default();
        snapshot.armed = true;
        snapshot.typed = (3, 42);
        snapshot.stage = Stage::Thinking;
        assert_eq!(snapshot.status_line(), "Armed: 3 of 42 chars");
    }

    #[test]
    fn the_status_line_reports_the_stage_when_not_armed() {
        let mut snapshot = Snapshot::default();
        snapshot.stage = Stage::Capturing;
        assert_eq!(snapshot.status_line(), "Capturing…");
        snapshot.stage = Stage::Idle;
        assert_eq!(snapshot.status_line(), "Ready");
    }

    #[test]
    fn the_status_line_shows_the_budget_once_there_is_one() {
        let mut snapshot = Snapshot::default();
        snapshot.remaining_tokens = 1234;
        assert_eq!(snapshot.status_line(), "1234 tokens left today");
    }

    /// A toast must go away on its own, or the next one can never be seen.
    #[test]
    fn a_toast_expires() {
        let mut toast = Toast {
            message: "hi".into(),
            is_error: false,
            set_at: Some(std::time::Instant::now()),
        };
        assert!(toast.visible());
        // Simulate an old toast rather than sleeping for it.
        toast.set_at = Some(std::time::Instant::now() - Toast::LIFETIME * 2);
        assert!(!toast.visible());
        toast.clear_if_expired();
        assert!(toast.message.is_empty());
    }

    #[test]
    fn an_empty_toast_is_never_visible() {
        assert!(!Toast::default().visible());
    }

    /// The snapshot is what the UI draws, and it must not alias the live state:
    /// a background write during a frame would otherwise tear the panel.
    #[test]
    fn a_snapshot_does_not_track_later_writes() {
        let mut state = State::default();
        state.answer.text = "first".into();
        let snapshot = state.snapshot();
        state.answer.text = "second".into();
        assert_eq!(snapshot.answer.text, "first");
    }
}
