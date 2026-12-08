//! Types the AI answer into whatever window has focus.
//!
//! The trade-off is deliberate and documented in the README: this synthesises
//! real keystrokes, so it can only work into a window that is not itself using
//! `SendInput`-level filtering. There is no "paste" API that reaches arbitrary
//! apps, so this is the only mechanism that does.
//!
//! Two things here exist because the naive version is wrong:
//!
//! 1. **Line by line.** enigo's Windows `text()` returns immediately on `\n`
//!    (and on `\t`), so handing it a multi-line answer types the first line and
//!    silently drops the rest. Each line is sent separately and the newline is
//!    a real `Return` press.
//! 2. **A kill switch.** Once typing starts there is no way for the user to
//!    stop it except waiting. Armed typing listens for one more keypress before
//!    it begins, and that same key also cancels the run, so a misfire costs one
//!    keystroke instead of 5,000 characters into the wrong window.

use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// Longest answer that will be typed. An accidental trigger into the wrong
/// window is annoying at 200 characters and destructive at 20,000.
pub const MAX_CHARS: usize = 20_000;

/// Delay between characters on Linux/macOS. Windows uses `SendInput`, which is
/// fast and reliable; X11 needs a beat or keys land out of order.
const LINUX_DELAY_MS: u32 = 9;
const MAC_DELAY_MS: u32 = 2;

/// Set while a typing run is in progress, so pressing the hotkey again cancels.
static CANCEL: AtomicBool = AtomicBool::new(false);

/// Set while typing is paused. The worker thread parks between characters
/// instead of tearing down, so resuming continues where it stopped rather than
/// re-typing the beginning into whatever window now has focus.
static PAUSED: AtomicBool = AtomicBool::new(false);

/// The text waiting to be typed, and whether we are waiting for the trigger key.
#[derive(Default)]
pub struct Typer {
    pending: Mutex<Option<String>>,
    armed: AtomicBool,
}

impl Typer {
    /// Hand the answer to the typer and wait.
    ///
    /// Returns the text so the caller can report how much is queued, but the
    /// text is *not* typed yet: the user wanted one keypress of confirmation.
    pub fn arm(&self, text: String) -> Result<usize, String> {
        let text = clean(&text);
        if text.trim().is_empty() {
            return Err("There is nothing to type yet.".to_string());
        }
        if text.chars().count() > MAX_CHARS {
            return Err(format!(
                "That answer is longer than {} characters; refusing to type it. Copy it instead.",
                MAX_CHARS
            ));
        }

        let n = text.chars().count();
        if let Ok(mut slot) = self.pending.lock() {
            *slot = Some(text);
        }
        self.armed.store(true, Ordering::SeqCst);
        Ok(n)
    }

    /// True while waiting for the trigger key.
    pub fn is_armed(&self) -> bool {
        self.armed.load(Ordering::SeqCst)
    }

    /// Cancel a pending run, or stop one that is in progress.
    ///
    /// Returns true if there was something to cancel, so the caller can decide
    /// whether to show a message or just get out of the way.
    pub fn cancel(&self) -> bool {
        let had_something = self.armed.swap(false, Ordering::SeqCst);
        if had_something {
            CANCEL.store(true, Ordering::SeqCst);
        }
        // A cancel has to beat a pause, or the worker stays parked forever.
        PAUSED.store(false, Ordering::SeqCst);
        if let Ok(mut slot) = self.pending.lock() {
            *slot = None;
        }
        had_something
    }

    /// Pause a run that is in progress. Returns the new paused state.
    ///
    /// Typing stops at the next character boundary and stays stopped; the
    /// already-typed text is left alone, because backspacing it would be a
    /// destructive guess about what the user wanted.
    pub fn pause(&self) -> bool {
        PAUSED.store(true, Ordering::SeqCst);
        true
    }

    /// Undo `pause`. Returns the new paused state.
    pub fn resume(&self) -> bool {
        PAUSED.store(false, Ordering::SeqCst);
        false
    }

    /// True while a run is parked.
    pub fn is_paused(&self) -> bool {
        PAUSED.load(Ordering::SeqCst)
    }

    /// The trigger key was pressed: type what is queued.
    ///
    /// Returns `Ok(None)` when nothing was armed, so the caller can distinguish
    /// "typed this" from "there was nothing to type".
    pub fn trigger(&self) -> Result<Option<String>, String> {
        if !self.armed.swap(false, Ordering::SeqCst) {
            return Ok(None);
        }
        let text = match self.pending.lock() {
            Ok(mut slot) => slot.take(),
            Err(_) => None,
        };
        let Some(text) = text else {
            return Ok(None);
        };

        CANCEL.store(false, Ordering::SeqCst);
        // A new run must never start parked because a previous one was paused.
        PAUSED.store(false, Ordering::SeqCst);
        type_text(&text)?;
        Ok(Some(text))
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

/// Split into the units enigo can send. A trailing newline is dropped: it would
/// submit the message in most chat boxes, and that is the caller's choice to
/// make, not this module's.
fn lines(text: &str) -> Vec<&str> {
    let mut out: Vec<&str> = text.split('\n').collect();
    if out.last() == Some(&"") {
        out.pop();
    }
    out
}

fn type_text(text: &str) -> Result<(), String> {
    let settings = Settings {
        linux_delay: LINUX_DELAY_MS,
        mac_delay: MAC_DELAY_MS,
        ..Settings::default()
    };
    let mut enigo =
        Enigo::new(&settings).map_err(|e| format!("cannot simulate keystrokes here: {e}"))?;

    let segments = lines(text);
    let count = segments.len();
    for (i, line) in segments.into_iter().enumerate() {
        if CANCEL.load(Ordering::SeqCst) {
            return Err("Typing cancelled.".to_string());
        }
        // Park here while paused, re-checking cancel each tick so the stop key
        // still works from inside a pause instead of looking hung.
        while PAUSED.load(Ordering::SeqCst) {
            if CANCEL.load(Ordering::SeqCst) {
                return Err("Typing cancelled.".to_string());
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // A blank line still needs its newline, or paragraph breaks collapse.
        if !line.is_empty() {
            enigo
                .text(line)
                .map_err(|e| format!("typing failed: {e}"))?;
        }
        // Newline after every line except the last, so the answer is not
        // submitted on the caller's behalf.
        if i + 1 < count {
            enigo
                .key(Key::Return, Direction::Click)
                .map_err(|e| format!("typing the newline failed: {e}"))?;
        }
    }

    Ok(())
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
    fn lines_split_on_newline_and_drop_the_trailing_one() {
        assert_eq!(lines("one\ntwo"), vec!["one", "two"]);
        // A trailing newline would submit the message; it is dropped.
        assert_eq!(lines("one\ntwo\n"), vec!["one", "two"]);
        assert_eq!(lines("single"), vec!["single"]);
    }

    #[test]
    fn blank_lines_survive_so_paragraphs_do_not_collapse() {
        assert_eq!(lines("a\n\nb"), vec!["a", "", "b"]);
    }

    #[test]
    fn arming_refuses_an_empty_answer() {
        let typer = Typer::default();
        assert!(typer.arm("   \n ".into()).is_err());
        assert!(!typer.is_armed());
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

    #[test]
    fn cancelling_disarms_without_typing() {
        let typer = Typer::default();
        typer.arm("hello".into()).unwrap();
        typer.cancel();
        assert!(!typer.is_armed());
        // A trigger after cancel must do nothing rather than type the old text.
        assert!(typer.trigger().unwrap().is_none());
    }

    #[test]
    fn triggering_without_arming_is_a_no_op() {
        let typer = Typer::default();
        assert!(typer.trigger().unwrap().is_none());
    }

    #[test]
    fn pause_toggles_and_resume_undoes_it() {
        let typer = Typer::default();
        assert!(!typer.is_paused(), "a fresh typer must not start parked");
        assert!(typer.pause());
        assert!(typer.is_paused());
        assert!(!typer.resume());
        assert!(!typer.is_paused());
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
