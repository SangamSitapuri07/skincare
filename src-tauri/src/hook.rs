//! "Press any key to type": one keystroke starts typing the last answer.
//!
//! `Alt+K` arms this. The next keypress — in *any* window, not just this app's
//! — types the answer. Nothing else can do that: a keystroke aimed at another
//! application is never delivered to this process, so a low-level keyboard hook
//! is the only mechanism that exists for it.
//!
//! ## What this is not
//!
//! It is not a keylogger, and the difference is structural rather than a
//! promise made in a comment:
//!
//! * **It is only installed while armed.** Arming installs it; firing,
//!   cancelling or timing out unhooks it. Between runs there is no hook at all,
//!   which is why `Alt+K` is a deliberate press rather than a mode.
//! * **It records nothing.** The callback reads the event type, the injected
//!   flag and a virtual-key code, uses them to answer one yes/no question, and
//!   discards them. No key is stored, buffered, logged or transmitted.
//! * **It swallows nothing.** It returns `CallNextHookEx` unconditionally, so
//!   the keystroke still reaches the window it was aimed at. That is the whole
//!   point: the character lands in the user's chat box, and typing begins
//!   behind it.
//! * **It ignores its own output.** Synthetic keystrokes carry
//!   `LLKHF_INJECTED`; they never re-trigger the hook.
//!
//! ## Why modifiers do not count
//!
//! Pressing `Ctrl` or `Shift` alone is normally the first half of a shortcut
//! aimed at the target window. Firing on that would start typing into whatever
//! the user was about to do something else with, so modifiers are skipped and
//! the hook keeps waiting.
//!
//! ## Why there is a deadline
//!
//! An armed hook that never fires would otherwise stay installed for the rest
//! of the session, which is precisely the state that deserves suspicion. After
//! [`ARMED_TIMEOUT`] it unhooks itself and says so.

pub use imp::*;

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, PeekMessageW, SetWindowsHookExW, TranslateMessage,
        UnhookWindowsHookEx, KBDLLHOOKSTRUCT, MSG, PM_REMOVE, WH_KEYBOARD_LL, WM_KEYDOWN,
        WM_SYSKEYDOWN,
    };

    /// How long an armed state survives before giving up.
    ///
    /// Long enough to click into the target window and press a key; short
    /// enough that an accidentally armed install does not sit with a keyboard
    /// hook installed for the rest of the session.
    pub const ARMED_TIMEOUT: Duration = Duration::from_secs(8);

    /// `KBDLLHOOKSTRUCT::flags` bit meaning "synthesised by software".
    const LLKHF_INJECTED: u32 = 0x10;

    static ACTIVE: AtomicBool = AtomicBool::new(false);
    static FIRED: AtomicBool = AtomicBool::new(false);
    static STOPPED: AtomicBool = AtomicBool::new(false);

    fn is_modifier(vk: u32) -> bool {
        matches!(
            vk as u16,
            VK_CONTROL | VK_SHIFT | VK_MENU | VK_LWIN | VK_RWIN
        )
    }

    unsafe extern "system" fn callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        // A negative code means Windows expects the event passed on untouched.
        if code >= 0 {
            let event = wparam as u32;
            if event == WM_KEYDOWN || event == WM_SYSKEYDOWN {
                let info = &*(lparam as *const KBDLLHOOKSTRUCT);
                let injected = info.flags & LLKHF_INJECTED != 0;
                if !injected && !is_modifier(info.vkCode) {
                    FIRED.store(true, Ordering::SeqCst);
                }
            }
        }

        // Always forward. Swallowing it would eat the user's first character.
        CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
    }

    /// Why an arm ended, which decides what the caller does next.
    #[derive(Debug, PartialEq, Eq)]
    pub enum ArmOutcome {
        /// A key was pressed. Type the answer.
        Triggered,
        /// Nothing to type: the deadline passed or the arm was cancelled.
        Abandoned(String),
    }

    /// Restart the countdown, which an arm always does.
    fn begin() {
        FIRED.store(false, Ordering::SeqCst);
        STOPPED.store(false, Ordering::SeqCst);
    }

    /// Install the hook and wait for one keypress.
    ///
    /// Blocks the calling thread, so call it from a background thread — never
    /// from the Tauri event loop. Returns as soon as a qualifying key is
    /// pressed, [`stop`] is called, or [`ARMED_TIMEOUT`] elapses.
    pub fn wait_for_keypress() -> ArmOutcome {
        // Only one arm at a time: two hooks would type the answer twice.
        if ACTIVE.swap(true, Ordering::SeqCst) {
            return ArmOutcome::Abandoned("Already waiting for a keypress.".to_string());
        }
        begin();

        let outcome = run_hook_loop();
        ACTIVE.store(false, Ordering::SeqCst);
        outcome
    }

    /// The hook thread's whole life, on one thread.
    ///
    /// `PeekMessageW` rather than `GetMessageW`: a blocking wait would make the
    /// deadline unreachable until the next unrelated message arrived, and
    /// "armed forever because nothing happened" is the exact failure worth
    /// avoiding. Low-level hooks are delivered while the installing thread
    /// pumps messages, so polling counts as pumping.
    fn run_hook_loop() -> ArmOutcome {
        // SAFETY: `WH_KEYBOARD_LL` with a null module handle is the documented
        // form for a global low-level keyboard hook. The callback is
        // `extern "system"` with the exact signature `HOOKPROC` requires, and
        // it is a plain function so its address is valid for the whole program.
        let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(callback), std::ptr::null_mut(), 0) };

        if hook.is_null() {
            return ArmOutcome::Abandoned(format!(
                "Cannot listen for a keypress (error {}). Another program may be \
                 blocking keyboard hooks.",
                std::io::Error::last_os_error()
            ));
        }

        let started = Instant::now();
        let mut outcome = ArmOutcome::Abandoned(
            "No key was pressed, so nothing was typed. Alt+K tries again.".to_string(),
        );

        loop {
            // Drain whatever is queued, which is also what invokes the hook.
            let mut message: MSG = unsafe { std::mem::zeroed() };
            while unsafe { PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0
            {
                unsafe {
                    TranslateMessage(&message as *const MSG);
                    DispatchMessageW(&message as *const MSG);
                }
            }

            if FIRED.load(Ordering::SeqCst) {
                outcome = ArmOutcome::Triggered;
                break;
            }
            if STOPPED.load(Ordering::SeqCst) {
                outcome = ArmOutcome::Abandoned("Cancelled.".to_string());
                break;
            }
            if started.elapsed() >= ARMED_TIMEOUT {
                break;
            }

            // 10 ms: below a keypress's duration, so no keystroke is missed
            // between polls, and cheap enough to poll for eight seconds.
            thread::sleep(Duration::from_millis(10));
        }

        unsafe {
            UnhookWindowsHookEx(hook);
        }
        outcome
    }

    /// End an armed wait without typing. A no-op when nothing is armed.
    pub fn stop() {
        STOPPED.store(true, Ordering::SeqCst);
    }

    /// True while a hook is installed, for the status the panel shows.
    pub fn is_active() -> bool {
        ACTIVE.load(Ordering::SeqCst)
    }

    /// Whether this build can trigger on any key at all.
    pub fn available() -> bool {
        true
    }
}

#[cfg(not(windows))]
mod imp {
    use std::time::Duration;

    pub const ARMED_TIMEOUT: Duration = Duration::from_secs(8);

    #[derive(Debug, PartialEq, Eq)]
    pub enum ArmOutcome {
        Triggered,
        Abandoned(String),
    }

    /// There is no cross-platform equivalent that sees a keystroke aimed at
    /// another window, and claiming one would be a lie the UI shows a tick for.
    pub fn wait_for_keypress() -> ArmOutcome {
        ArmOutcome::Abandoned(
            "Pressing any key to type needs Windows. Ctrl+Shift+Y types on this platform."
                .to_string(),
        )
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

    /// The platform capability cannot be claimed on a platform that lacks it,
    /// because the panel renders a tick from this.
    #[test]
    fn availability_matches_the_platform() {
        assert_eq!(available(), cfg!(windows));
    }

    /// Nothing is armed until something arms it. This is what makes the
    /// "always running key hook" reading impossible: the process starts with no
    /// hook, and the status field says so.
    #[test]
    fn nothing_is_armed_at_rest() {
        assert!(!is_active());
    }

    /// Stopping when nothing is armed must be harmless — `Ctrl+Shift+X` is a
    /// registered hotkey and can be pressed at any moment.
    #[test]
    fn stopping_without_an_arm_is_a_no_op() {
        stop();
        assert!(!is_active());
    }

    /// The platform without the hook must say so rather than reporting an arm
    /// that cannot see anything.
    #[cfg(not(windows))]
    #[test]
    fn other_platforms_refuse_instead_of_pretending() {
        match wait_for_keypress() {
            ArmOutcome::Abandoned(message) => {
                assert!(message.contains("Windows"), "{message}");
                assert!(message.contains("Ctrl+Shift+Y"), "{message}");
            }
            ArmOutcome::Triggered => panic!("no hook exists here to trigger"),
        }
    }
}
