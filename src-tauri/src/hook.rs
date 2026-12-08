//! The keyboard hook behind `Alt+K`: one keypress, one character of the answer.
//!
//! `Alt+K` arms a session. From then on every key the user presses — in any
//! window, not just this app's — is replaced by the next character of the last
//! answer. The user sets the pace; the answer is the text.
//!
//! ## The press is swallowed on purpose
//!
//! This is the one place in the app that does not forward a keystroke. If the
//! user's own `q` reached the window as well as the answer's next letter, every
//! character would appear twice. So the callback consumes the press and types
//! the replacement itself. Nothing the user typed is sent anywhere.
//!
//! That makes the scope rules load-bearing rather than decorative:
//!
//! * **It only exists between `Alt+K` and the end of the answer (or a cancel).**
//!   Outside a session no hook is installed at all, so every keypress in every
//!   program on the machine is untouched.
//! * **It stores nothing about the press.** No key code is read, kept, logged or
//!   transmitted. The callback asks one question — "is this a key-down the user
//!   meant?" — and either swallows it or forwards it.
//! * **It ignores synthetic input.** Its own injections carry
//!   `LLKHF_INJECTED`; treating them as user presses would make it type the
//!   whole answer by itself, which is exactly what this replaces.
//! * **Modifiers and their friends pass through untouched.** `Ctrl`, `Shift`,
//!   `Alt`, `Win`, `Esc` and the function keys are left alone so the user can
//!   still use the app's own shortcuts and get out of a session.
//! * **It has a deadline.** A session that never progresses unhooks itself, so
//!   an accidental `Alt+K` cannot leave a keyboard hook installed indefinitely.

pub use imp::*;

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        VK_CONTROL, VK_ESCAPE, VK_F1, VK_F24, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, PeekMessageW, SetWindowsHookExW, TranslateMessage,
        UnhookWindowsHookEx, KBDLLHOOKSTRUCT, MSG, PM_REMOVE, WH_KEYBOARD_LL, WM_KEYDOWN,
        WM_SYSKEYDOWN,
    };

    use crate::typer::{Injector, Typer};

    /// How long a session may sit with no progress before it ends itself.
    ///
    /// Two minutes of no keypress is a walk away from the keyboard, not a pause
    /// mid-word. The deadline exists so an accidental `Alt+K` cannot leave a
    /// keyboard hook installed for the rest of the session.
    pub const IDLE_TIMEOUT: Duration = Duration::from_secs(120);

    /// `KBDLLHOOKSTRUCT::flags` bit meaning "synthesised by software".
    const LLKHF_INJECTED: u32 = 0x10;

    /// The typer the callback pulls characters from. Global because a hook
    /// callback receives no context pointer and cannot close over anything.
    ///
    /// `Arc` rather than a raw pointer: the session thread holds one strong
    /// reference for as long as the hook is installed, so the value cannot be
    /// freed underneath the callback even if the app is shutting down.
    static TYPER: Mutex<Option<Arc<Typer>>> = Mutex::new(None);

    /// Set when the session should stop for a reason other than exhaustion.
    static STOPPED: AtomicBool = AtomicBool::new(false);

    /// Set while the hook is installed, for the status readout.
    static ACTIVE: AtomicBool = AtomicBool::new(false);

    /// Keys that must reach the window they were aimed at.
    ///
    /// The first group are modifiers, which are half of a shortcut. `Esc` is the
    /// universal "get me out" key, and a user who wants to abort a session
    /// should not have an `Esc` character typed into their document instead.
    /// Function keys stay because games and terminals bind them, and because
    /// nothing about them reads as "type this".
    fn is_passthrough(vk: u32) -> bool {
        let vk = vk as u16;
        matches!(vk, VK_CONTROL | VK_SHIFT | VK_MENU | VK_LWIN | VK_RWIN | VK_ESCAPE)
            || (VK_F1..=VK_F24).contains(&vk)
    }

    unsafe extern "system" fn callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        // A negative code means Windows expects the event passed on untouched.
        if code < 0 {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        let event = wparam as u32;
        let is_key_down = event == WM_KEYDOWN || event == WM_SYSKEYDOWN;
        if !is_key_down {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        let info = &*(lparam as *const KBDLLHOOKSTRUCT);

        // Our own injections. Forwarding them is right; treating them as a
        // user press would let the hook type the answer without the user.
        if info.flags & LLKHF_INJECTED != 0 {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        if is_passthrough(info.vkCode) {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        let Some(typer) = TYPER.lock().ok().and_then(|guard| guard.clone()) else {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        };

        // Paused: the key is deliberately dropped, not forwarded. Forwarding it
        // would let a pause type the user's own letters into the document,
        // which is the one thing a paused session must not do.
        if typer.is_paused() {
            return 1;
        }

        let Some(ch) = typer.next_char() else {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        };

        // The user's keypress is replaced by the answer's next character.
        match Injector::new().and_then(|mut injector| injector.put(ch)) {
            Ok(()) => 1,
            Err(message) => {
                // Report through the same channel every other failure uses, and
                // forward the key rather than eating it: an injection failure
                // must not turn into an unresponsive keyboard.
                crate::assist::notify_global(&message, true);
                CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
            }
        }
    }

    /// Arm a session and run the hook until it ends.
    ///
    /// Blocks the calling thread, so call it from a background thread — never
    /// from the Tauri event loop. Ends when the answer is exhausted, when
    /// [`stop`] is called, or after [`IDLE_TIMEOUT`] with no keypress.
    ///
    /// `typer` is held by this function for the whole session, which is what
    /// keeps the callback's copy alive.
    pub fn run_session(typer: Arc<Typer>) {
        if ACTIVE.swap(true, Ordering::SeqCst) {
            return;
        }
        STOPPED.store(false, Ordering::SeqCst);

        if let Ok(mut slot) = TYPER.lock() {
            *slot = Some(Arc::clone(&typer));
        }

        // SAFETY: `WH_KEYBOARD_LL` with a null module handle is the documented
        // form for a global low-level keyboard hook. The callback is
        // `extern "system"` with the exact signature `HOOKPROC` requires, and it
        // is a plain function, so its address is valid for the whole program.
        let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(callback), std::ptr::null_mut(), 0) };

        if hook.is_null() {
            crate::assist::notify_global(
                &format!(
                    "Cannot listen for keypresses (error {}). Another program may be \
                     blocking keyboard hooks.",
                    std::io::Error::last_os_error()
                ),
                true,
            );
            typer.cancel();
            finish();
            return;
        }

        let mut last_progress = Instant::now();
        let mut seen = typer.progress().0;

        loop {
            // Draining the queue is what invokes the hook. `PeekMessageW`
            // rather than a blocking `GetMessageW`, because the deadline has to
            // be reachable when no input arrives at all.
            let mut message: MSG = unsafe { std::mem::zeroed() };
            while unsafe { PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0
            {
                unsafe {
                    TranslateMessage(&message as *const MSG);
                    DispatchMessageW(&message as *const MSG);
                }
            }

            if STOPPED.load(Ordering::SeqCst) || !typer.is_armed() {
                break;
            }

            let now_typed = typer.progress().0;
            if now_typed != seen {
                seen = now_typed;
                last_progress = Instant::now();
            } else if last_progress.elapsed() >= IDLE_TIMEOUT {
                crate::assist::notify_global(
                    "Typing stopped after two minutes with no key pressed.",
                    false,
                );
                typer.cancel();
                break;
            }

            // 10 ms: below a keypress's duration, so no keystroke is missed
            // between polls, and cheap enough to poll for minutes.
            thread::sleep(Duration::from_millis(10));
        }

        unsafe {
            UnhookWindowsHookEx(hook);
        }
        finish();
    }

    fn finish() {
        if let Ok(mut slot) = TYPER.lock() {
            *slot = None;
        }
        ACTIVE.store(false, Ordering::SeqCst);
    }

    /// End a session from outside the hook thread.
    ///
    /// Safe to call when nothing is running: it is a no-op then.
    pub fn stop() {
        STOPPED.store(true, Ordering::SeqCst);
    }

    /// True while the hook is installed, for the status the panel shows.
    pub fn is_active() -> bool {
        ACTIVE.load(Ordering::SeqCst)
    }

    /// Whether this build can type per keypress at all.
    pub fn available() -> bool {
        true
    }
}

#[cfg(not(windows))]
mod imp {
    use std::sync::Arc;
    use std::time::Duration;

    use crate::typer::Typer;

    pub const IDLE_TIMEOUT: Duration = Duration::from_secs(120);

    /// There is no cross-platform equivalent that sees a keystroke aimed at
    /// another window, and claiming one would be a lie the panel shows a tick
    /// for. Named honestly, at the point of use.
    pub fn run_session(_typer: Arc<Typer>) {
        crate::assist::notify_global(
            "Typing per keypress needs Windows. Run this on Windows to use Alt+K.",
            true,
        );
    }

    pub fn stop() {}

    pub fn is_active() -> bool {
        false
    }

    pub fn available() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The capability flag cannot claim a platform can do this when it cannot;
    /// the shortcut list is rendered from it.
    #[test]
    fn availability_matches_the_platform() {
        assert_eq!(available(), cfg!(windows));
    }

    /// Nothing is hooked at rest. This is what makes the "always-on key hook"
    /// reading impossible rather than merely discouraged.
    #[test]
    fn nothing_is_active_at_rest() {
        assert!(!is_active());
    }

    /// Stopping when nothing runs must be harmless: `Ctrl+Shift+X` is a
    /// registered hotkey and can be pressed at any moment.
    #[test]
    fn stopping_without_a_session_is_a_no_op() {
        stop();
        assert!(!is_active());
    }
}
