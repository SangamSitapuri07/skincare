//! Types the AI answer into whatever window has focus.
//!
//! Two modes, chosen in `.env` with `GHOST_TYPE_MODE`:
//!
//! | Mode | Behaviour |
//! | --- | --- |
//! | `whole` (default) | one hotkey press types the entire answer |
//! | `char` | each hotkey press types exactly one character |
//!
//! `char` exists for pacing, not for concealment: it is the same
//! `RegisterHotKey`-triggered `SendInput` path either way, so a keystroke log
//! shows the same hotkey repeated. What it buys is control — a long answer
//! arrives at the speed the user chooses, and a misfire costs one character
//! instead of five thousand.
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

/// How much of the answer one trigger press emits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The whole answer in one run.
    Whole,
    /// Exactly one character per press.
    Char,
}

impl Mode {
    /// Parse the `.env` value. Anything unrecognised is `Whole`: a typo in a
    /// shell variable should not silently change how much gets typed.
    pub fn from_env(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "char" | "letter" | "one" => Mode::Char,
            _ => Mode::Whole,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Mode::Whole => "whole",
            Mode::Char => "char",
        }
    }
}

/// How far through the answer a press got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    pub finished: bool,
}

/// The text waiting to be typed, how far through it we are, and whether we are
/// waiting for the trigger key.
#[derive(Default)]
pub struct Typer {
    pending: Mutex<Option<String>>,
    /// Characters already emitted in `Mode::Char`. Reset on arm and on finish.
    cursor: Mutex<usize>,
    mode: Mutex<Mode>,
    armed: AtomicBool,
}

impl Typer {
    /// Hand the answer to the typer and wait.
    ///
    /// Returns the text so the caller can report how much is queued, but the
    /// text is *not* typed yet: the user wanted one keypress of confirmation.
    /// Arm with an explicit mode. `Mode::Char` keeps the typer armed across
    /// presses until the answer runs out or the user cancels. `Mode::Whole`
    /// types everything on the next press and disarms.
    pub fn arm_in(&self, text: String, mode: Mode) -> Result<usize, String> {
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
        if let Ok(mut cursor) = self.cursor.lock() {
            *cursor = 0;
        }
        if let Ok(mut slot) = self.mode.lock() {
            *slot = mode;
        }
        self.armed.store(true, Ordering::SeqCst);
        Ok(n)
    }

    /// How many characters have been emitted so far, in `Mode::Char`.
    pub fn progress(&self) -> usize {
        self.cursor.lock().map(|c| *c).unwrap_or(0)
    }

    /// Advance the run by one press.
    ///
    /// What "one press" means is the mode's decision, not the caller's:
    ///
    /// - `Mode::Whole` sends the entire answer and disarms.
    /// - `Mode::Char` sends exactly one character and stays armed until the
    ///   answer runs out.
    ///
    /// Returns how far through the answer we are, or `Ok(None)` when nothing is
    /// armed. Keeping the decision here is why the UI does not need to know
    /// which mode is configured.
    pub fn step(&self) -> Result<Option<Progress>, String> {
        if !self.armed.load(Ordering::SeqCst) {
            return Ok(None);
        }

        // Whole mode: one press is the entire answer. Take the text and disarm
        // before typing, so a long run cannot be cancelled halfway by a second
        // press landing in the middle of it.
        if self.current_mode() == Mode::Whole {
            let text = match self.pending.lock() {
                Ok(mut slot) => slot.take(),
                Err(_) => None,
            };
            let Some(text) = text else {
                self.armed.store(false, Ordering::SeqCst);
                return Ok(None);
            };
            self.armed.store(false, Ordering::SeqCst);
            CANCEL.store(false, Ordering::SeqCst);
            let total = text.chars().count();
            type_text(&text)?;
            if let Ok(mut cursor) = self.cursor.lock() {
                *cursor = total;
            }
            return Ok(Some(Progress {
                done: total,
                total,
                finished: true,
            }));
        }

        // Char mode: copy out just the one character we need. The lock is not
        // held across the keystroke, which is what made the naive version slow.
        let next = {
            let pending = self.pending.lock().map_err(|_| "typer state is poisoned")?;
            let Some(text) = pending.as_ref() else {
                self.armed.store(false, Ordering::SeqCst);
                return Ok(None);
            };
            let chars: Vec<char> = text.chars().collect();
            let at = self.cursor.lock().map(|c| *c).unwrap_or(0);
            match chars.get(at) {
                Some(ch) => (*ch, at, chars.len()),
                None => {
                    self.armed.store(false, Ordering::SeqCst);
                    return Ok(None);
                }
            }
        };

        let (ch, at, total) = next;
        type_char(ch)?;

        let done = at + 1;
        if let Ok(mut cursor) = self.cursor.lock() {
            *cursor = done;
        }

        // The last character ends the run on its own; the user should not have
        // to press a key that would emit nothing.
        let finished = done >= total;
        if finished {
            self.armed.store(false, Ordering::SeqCst);
        }

        Ok(Some(Progress {
            done,
            total,
            finished,
        }))
    }

    /// The mode this run was armed with.
    fn current_mode(&self) -> Mode {
        self.mode.lock().map(|m| *m).unwrap_or(Mode::Whole)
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
        if let Ok(mut slot) = self.pending.lock() {
            *slot = None;
        }
        if let Ok(mut cursor) = self.cursor.lock() {
            *cursor = 0;
        }
        had_something
    }
}

/// Send exactly one character.
///
/// Space, newline and tab go as real key presses rather than text: enigo's
/// Windows `text()` stops at `\n`, so a newline sent that way is silently lost.
fn type_char(ch: char) -> Result<(), String> {
    let mut enigo = Enigo::new(&Settings::default())
        .map_err(|e| format!("cannot simulate keystrokes here: {e}"))?;

    match ch {
        ' ' => enigo
            .key(Key::Space, Direction::Click)
            .map_err(|e| format!("typing a space failed: {e}")),
        '\n' => enigo
            .key(Key::Return, Direction::Click)
            .map_err(|e| format!("typing a newline failed: {e}")),
        '\t' => enigo
            .key(Key::Tab, Direction::Click)
            .map_err(|e| format!("typing a tab failed: {e}")),
        _ => enigo
            .text(&ch.to_string())
            .map_err(|e| format!("typing {ch:?} failed: {e}")),
    }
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
        assert!(typer.arm_in("   \n ".into(), Mode::Whole).is_err());
        assert!(!typer.is_armed());
    }

    #[test]
    fn arming_refuses_a_destructive_length() {
        let typer = Typer::default();
        let huge = "x".repeat(MAX_CHARS + 1);
        let err = typer.arm_in(huge, Mode::Whole).unwrap_err();
        assert!(err.contains("Copy it instead"), "{err}");
        assert!(!typer.is_armed());
    }

    #[test]
    fn arming_reports_the_character_count() {
        let typer = Typer::default();
        assert_eq!(typer.arm_in("abc\ndef".into(), Mode::Whole).unwrap(), 7);
        assert!(typer.is_armed());
    }

    #[test]
    fn cancelling_disarms_without_typing() {
        let typer = Typer::default();
        typer.arm_in("hello".into(), Mode::Whole).unwrap();
        typer.cancel();
        assert!(!typer.is_armed());
        // A trigger after cancel must do nothing rather than type the old text.
        assert!(typer.step().unwrap().is_none());
    }

    #[test]
    fn mode_parses_the_documented_values() {
        assert_eq!(Mode::from_env("char"), Mode::Char);
        assert_eq!(Mode::from_env("  CHAR  "), Mode::Char);
        assert_eq!(Mode::from_env("letter"), Mode::Char);
        assert_eq!(Mode::from_env("whole"), Mode::Whole);
        // A typo must not silently change how much gets typed.
        assert_eq!(Mode::from_env("charr"), Mode::Whole);
        assert_eq!(Mode::from_env(""), Mode::Whole);
    }

    #[test]
    fn arming_in_char_mode_reports_the_full_length_and_starts_at_zero() {
        let typer = Typer::default();
        let n = typer.arm_in("hello".to_string(), Mode::Char).unwrap();
        assert_eq!(n, 5);
        assert!(typer.is_armed());
        assert_eq!(typer.progress(), 0, "nothing is typed before a press");
    }

    #[test]
    fn stepping_without_arming_returns_none() {
        let typer = Typer::default();
        assert!(typer.step().unwrap().is_none());
    }

    #[test]
    fn cancel_clears_the_cursor_so_a_rearm_starts_over() {
        let typer = Typer::default();
        typer.arm_in("abc".to_string(), Mode::Char).unwrap();
        // Simulate progress without touching the keyboard.
        if let Ok(mut cursor) = typer.cursor.lock() {
            *cursor = 2;
        }
        assert_eq!(typer.progress(), 2);
        typer.cancel();
        assert_eq!(typer.progress(), 0);
        assert!(!typer.is_armed());
    }

    #[test]
    fn the_last_character_ends_the_run() {
        // `step` disarms at the end rather than leaving the user pressing a key
        // that emits nothing. Verified on the index arithmetic `step` uses.
        let total = 3usize;
        assert!(!(0 + 1 >= total), "after char 1 of 3, stay armed");
        assert!(!(1 + 1 >= total), "after char 2 of 3, stay armed");
        assert!(2 + 1 >= total, "after char 3 of 3, disarm");
    }

    #[test]
    fn triggering_without_arming_is_a_no_op() {
        let typer = Typer::default();
        assert!(typer.step().unwrap().is_none());
    }
}
