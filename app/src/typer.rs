//! Types the AI answer one character at a time, as the user presses keys.
//!
//! The user drives the pacing: every keypress they make in the target window
//! puts the *next* character of the answer into it. Nothing is typed on its
//! own, and nothing is typed faster than the user presses.
//!
//! ## Why the keypress is replaced rather than added to
//!
//! If the user's own key reached the window as well, every character would
//! appear twice — their `q` followed by the answer's next letter. So the hook
//! that sees the press also swallows it, and the character that lands is the
//! answer's. That is the whole mechanism: the user supplies the rhythm, this
//! module supplies the text.
//!
//! ## What it still refuses to do
//!
//! Control characters other than newline and tab are stripped: a stray `ESC`
//! from a model answer must never reach a terminal. A trailing newline is
//! dropped, because it would submit the message on the user's behalf.
//!
//! ## The ceiling
//!
//! 20,000 characters. Long enough for any real answer, short enough that a
//! session left running cannot dribble a novel into the wrong window.

use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// Longest answer that will be typed at all.
pub const MAX_CHARS: usize = 20_000;

/// Delay between characters on Linux/macOS. Windows uses `SendInput`, which is
/// fast and reliable; X11 needs a beat or keys land out of order.
const LINUX_DELAY_MS: u32 = 9;
const MAC_DELAY_MS: u32 = 2;

/// Set while a session is active, so the stop keys can interrupt an injection.
static CANCEL: AtomicBool = AtomicBool::new(false);

/// Set while the session is paused. Queued keypresses are dropped rather than
/// buffered: coming back from a pause into a burst of pent-up characters is
/// worse than losing them.
static PAUSED: AtomicBool = AtomicBool::new(false);

/// The answer being typed, and how far through it we are.
struct Session {
    chars: Vec<char>,
    at: usize,
}

impl Session {
    fn exhausted(&self) -> bool {
        self.at >= self.chars.len()
    }
}

/// The text waiting to be typed, one character per keypress.
#[derive(Default)]
pub struct Typer {
    session: Mutex<Option<Session>>,
    active: AtomicBool,
}

impl Typer {
    /// Hand the answer to the typer and wait for the user's first keypress.
    ///
    /// Returns the character count so the caller can say how much is queued.
    /// Nothing is typed by this call.
    pub fn arm(&self, text: String) -> Result<usize, String> {
        let text = clean(&text);
        if text.trim().is_empty() {
            return Err("There is nothing to type yet.".to_string());
        }
        // Trimmed *after* cleaning so a trailing newline cannot be smuggled in
        // by the control-character filter that just ran.
        let text = text.strip_suffix('\n').unwrap_or(&text).to_string();
        if text.trim().is_empty() {
            return Err("There is nothing to type yet.".to_string());
        }

        let chars: Vec<char> = text.chars().collect();
        if chars.len() > MAX_CHARS {
            return Err(format!(
                "That answer is longer than {} characters; refusing to type it. Copy it instead.",
                MAX_CHARS
            ));
        }

        let total = chars.len();
        if let Ok(mut slot) = self.session.lock() {
            *slot = Some(Session { chars, at: 0 });
        }
        self.active.store(true, Ordering::SeqCst);
        CANCEL.store(false, Ordering::SeqCst);
        PAUSED.store(false, Ordering::SeqCst);
        Ok(total)
    }

    /// True while a session is waiting for keypresses or still typing.
    pub fn is_armed(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    /// True while the session is parked.
    pub fn is_paused(&self) -> bool {
        PAUSED.load(Ordering::SeqCst)
    }

    /// Cancel a session, waiting or in progress.
    ///
    /// Returns true if there was something to cancel, so the caller can decide
    /// whether to say anything.
    pub fn cancel(&self) -> bool {
        let had_something = self.active.swap(false, Ordering::SeqCst);
        if had_something {
            CANCEL.store(true, Ordering::SeqCst);
        }
        // Cancel has to beat a pause, or the worker stays parked forever.
        PAUSED.store(false, Ordering::SeqCst);
        if let Ok(mut slot) = self.session.lock() {
            *slot = None;
        }
        had_something
    }

    /// Park the session. Returns the new paused state.
    pub fn pause(&self) -> bool {
        if self.active.load(Ordering::SeqCst) {
            PAUSED.store(true, Ordering::SeqCst);
        }
        PAUSED.load(Ordering::SeqCst)
    }

    /// Un-park it. Returns the new paused state.
    pub fn resume(&self) -> bool {
        PAUSED.store(false, Ordering::SeqCst);
        false
    }

    /// The next character to type, or `None` when there is nothing left.
    ///
    /// Advances the cursor, so this is the only way the session makes progress.
    /// Disarms itself on the last character, which is what ends a session
    /// without the caller having to poll for completion.
    pub fn next_char(&self) -> Option<char> {
        if CANCEL.load(Ordering::SeqCst) {
            return None;
        }

        let mut guard = self.session.lock().ok()?;
        let session = guard.as_mut()?;

        if session.exhausted() {
            self.active.store(false, Ordering::SeqCst);
            *guard = None;
            return None;
        }

        let ch = session.chars[session.at];
        session.at += 1;

        if session.exhausted() {
            self.active.store(false, Ordering::SeqCst);
            *guard = None;
        }

        Some(ch)
    }

    /// How many characters have been typed of how many in total.
    pub fn progress(&self) -> (usize, usize) {
        match self.session.lock() {
            Ok(guard) => match guard.as_ref() {
                Some(session) => (session.at, session.chars.len()),
                None => (0, 0),
            },
            Err(_) => (0, 0),
        }
    }
}

/// Strip what must never be typed into a terminal or a chat box.
///
/// Control characters other than newline and tab are dropped rather than sent:
/// a `\x1b` in the middle of an answer could drive a terminal, and there is no
/// legitimate reason for a vision model's answer to contain one.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .collect()
}

/// Put one character into the focused window.
///
/// `enigo::text()` returns early on `\n` and `\t`, and it is given a single
/// character here so neither can appear — but they are still mapped to real key
/// presses so a multi-line answer keeps its line breaks.
pub struct Injector {
    enigo: Enigo,
}

impl Injector {
    pub fn new() -> Result<Self, String> {
        let settings = Settings {
            linux_delay: LINUX_DELAY_MS,
            mac_delay: MAC_DELAY_MS,
            ..Settings::default()
        };
        let enigo = Enigo::new(&settings)
            .map_err(|e| format!("cannot simulate keystrokes here: {e}"))?;
        Ok(Self { enigo })
    }

    /// Type one unit. Returns an error only for a real injection failure, so a
    /// single bad character stops the run instead of being silently skipped.
    pub fn put(&mut self, ch: char) -> Result<(), String> {
        match ch {
            '\n' => self
                .enigo
                .key(Key::Return, Direction::Click)
                .map_err(|e| format!("typing a line break failed: {e}")),
            '\t' => self
                .enigo
                .key(Key::Tab, Direction::Click)
                .map_err(|e| format!("typing a tab failed: {e}")),
            other => {
                let mut buffer = [0u8; 4];
                self.enigo
                    .text(other.encode_utf8(&mut buffer))
                    .map_err(|e| format!("typing {other:?} failed: {e}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_are_removed() {
        // A stray ESC in a model answer must not reach a terminal.
        let cleaned = clean("hello\u{1b}[31m red\u{0} world");
        assert!(!cleaned.contains('\u{1b}'), "{cleaned:?}");
        assert!(!cleaned.contains('\0'), "{cleaned:?}");
        assert!(cleaned.contains("hello"), "{cleaned:?}");
        // Newlines and tabs survive: they are legitimate formatting.
        assert_eq!(clean("a\nb\tc"), "a\nb\tc");
    }

    #[test]
    fn arming_refuses_an_empty_answer() {
        let typer = Typer::default();
        assert!(typer.arm("   \n ".into()).is_err());
        assert!(!typer.is_armed());
    }

    /// A trailing newline would submit the message in a chat box, and the user
    /// never asked for that — it is their call whether to press Enter.
    #[test]
    fn arming_drops_a_trailing_newline_but_keeps_inner_ones() {
        let typer = Typer::default();
        assert_eq!(typer.arm("one\ntwo\n".into()).unwrap(), 7);
        assert_eq!(typer.next_char(), Some('o'));
    }

    #[test]
    fn arming_refuses_a_destructive_length() {
        let typer = Typer::default();
        let huge = "x".repeat(MAX_CHARS + 1);
        let err = typer.arm(huge).unwrap_err();
        assert!(err.contains("Copy it instead"), "{err}");
        assert!(!typer.is_armed());
    }

    #[test]
    fn arming_reports_the_character_count() {
        let typer = Typer::default();
        assert_eq!(typer.arm("abc\ndef".into()).unwrap(), 7);
        assert!(typer.is_armed());
    }

    /// The whole feature in one test: one call, one character, in order.
    #[test]
    fn each_call_yields_exactly_one_character_in_order() {
        let typer = Typer::default();
        typer.arm("hi".into()).unwrap();
        assert_eq!(typer.next_char(), Some('h'));
        assert_eq!(typer.next_char(), Some('i'));
        assert_eq!(typer.next_char(), None, "no text is invented after the end");
    }

    /// The session ends itself on the last character, so the caller can detect
    /// completion without polling a separate flag.
    #[test]
    fn the_session_disarms_once_the_last_character_is_handed_out() {
        let typer = Typer::default();
        typer.arm("a".into()).unwrap();
        assert!(typer.is_armed());
        assert_eq!(typer.next_char(), Some('a'));
        assert!(!typer.is_armed(), "an exhausted session must not stay armed");
        assert_eq!(typer.next_char(), None);
    }

    #[test]
    fn progress_counts_what_was_actually_typed() {
        let typer = Typer::default();
        typer.arm("abcd".into()).unwrap();
        assert_eq!(typer.progress(), (0, 4));
        typer.next_char();
        typer.next_char();
        assert_eq!(typer.progress(), (2, 4));
    }

    #[test]
    fn cancelling_disarms_without_typing() {
        let typer = Typer::default();
        typer.arm("hello".into()).unwrap();
        typer.cancel();
        assert!(!typer.is_armed());
        // A pull after cancel must yield nothing rather than the old text.
        assert_eq!(typer.next_char(), None);
    }

    #[test]
    fn asking_for_a_character_without_arming_is_a_no_op() {
        let typer = Typer::default();
        assert_eq!(typer.next_char(), None);
    }

    #[test]
    fn pause_toggles_and_resume_undoes_it() {
        let typer = Typer::default();
        assert!(!typer.is_paused(), "a fresh typer must not start parked");
        typer.arm("hello".into()).unwrap();
        assert!(typer.pause());
        assert!(typer.is_paused());
        assert!(!typer.resume());
        assert!(!typer.is_paused());
    }

    #[test]
    fn a_new_session_starts_unpaused() {
        let typer = Typer::default();
        typer.pause();
        typer.arm("hello".into()).unwrap();
        assert!(!typer.is_paused(), "arm must clear a stale pause");
    }

    #[test]
    fn cancel_releases_a_pause_so_the_worker_cannot_stay_parked() {
        let typer = Typer::default();
        typer.pause();
        typer.arm("hello".into()).unwrap();
        typer.cancel();
        // Cancel is the escape hatch: it must win against a pause, not queue
        // behind it, or the typing thread never exits.
        assert!(!typer.is_paused());
        assert!(!typer.is_armed());
    }
}
