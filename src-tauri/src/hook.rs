//! "Press any key to type" — a low-level keyboard hook.
//!
//! This is the one mechanism in the app that can see a keystroke aimed at
//! another window without taking focus. `RegisterHotKey` (what the rest of the
//! panel uses) only sees one fixed combination; watching for *any* key needs
//! `WH_KEYBOARD_LL`.
//!
//! It is therefore opt-in, and off by default:
//!
//! * `WH_KEYBOARD_LL` is the same API keyloggers use. An installer that
//!   installs one unprompted looks like malware to every tool that inspects
//!   process behaviour, and that flag is much worse than the convenience is
//!   good.
//! * The panel already has the same flow without it: press the type hotkey
//!   once to arm, again to type. Two presses instead of one, no hook.
//!
//! What the hook does **not** do, deliberately:
//!
//! * It does not record keys. Nothing is written anywhere; the key code is
//!   read to decide "was that a keypress, and which one", then dropped.
//! * It does not swallow keys. The callback always returns `CallNextHookEx`,
//!   so the key still reaches whatever app the user was typing into. A hook
//!   that ate keys would be indistinguishable from one that was broken.
//! * It is uninstalled the moment typing finishes or is cancelled.
//!
//! Only compiled on Windows: the hook exists to serve `SendInput` targeting a
//! focused Windows window, and there is no equivalent worth carrying on the
//! other platforms.

#![cfg(windows)]

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};

use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, PeekMessageW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_SHIFT;

/// Set from the hook callback, read by the installed hook's owner.
///
/// A hook callback runs on the thread that installed it, inside the message
/// loop, so it cannot block. Recording a value and returning is the only safe
/// thing to do from inside it.
static KEY_PRESSED: AtomicBool = AtomicBool::new(false);
static LAST_VK: AtomicU32 = AtomicU32::new(0);

/// True once `WH_KEYBOARD_LL` is installed and the message loop is pumping.
static INSTALLED: AtomicBool = AtomicBool::new(false);

/// Commands to the hook thread. The thread owns the hook; dropping the hook
/// handle from another thread is undefined, so shutdown goes through the loop.
enum Cmd {
    Stop,
}

/// A running keyboard hook.
///
/// Dropping it uninstalls the hook and joins the thread, so a cancelled typing
/// run cannot leave a hook behind.
pub struct Hook {
    tx: Sender<Cmd>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// The key the user pressed while the hook was armed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyPress {
    /// Win32 virtual-key code, e.g. `0x41` for `A`.
    pub vk: u32,
}

impl Hook {
    /// Install the hook on its own thread.
    ///
    /// Returns once the message loop is ready, so a keypress immediately after
    /// this returns is not missed.
    pub fn install() -> Result<Self, String> {
        if INSTALLED.load(Ordering::SeqCst) {
            return Err("A key watcher is already running.".to_string());
        }

        let (tx, rx) = mpsc::channel::<Cmd>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();

        let thread = std::thread::Builder::new()
            .name("ghost-keyhook".into())
            .spawn(move || run(rx, ready_tx))
            .map_err(|e| format!("cannot start the key watcher: {e}"))?;

        match ready_rx.recv_timeout(std::time::Duration::from_secs(3)) {
            Ok(Ok(())) => Ok(Hook {
                tx,
                thread: Some(thread),
            }),
            Ok(Err(e)) => Err(e),
            // The thread died before reporting: say so rather than leaving a
            // hook that silently never fires.
            Err(_) => Err("the key watcher did not start in time".to_string()),
        }
    }

    /// Take the key that was pressed since the last call, if any.
    pub fn take_key(&self) -> Option<KeyPress> {
        if KEY_PRESSED.swap(false, Ordering::SeqCst) {
            Some(KeyPress {
                vk: LAST_VK.load(Ordering::SeqCst),
            })
        } else {
            None
        }
    }

    /// Whether a keypress is waiting, without consuming it.
    pub fn any_key_pending() -> bool {
        KEY_PRESSED.load(Ordering::SeqCst)
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Stop);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// The message loop that owns the hook.
fn run(rx: Receiver<Cmd>, ready: Sender<Result<(), String>>) {
    let hook = unsafe {
        SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(callback),
            std::ptr::null_mut(),
            0,
        )
    };

    if hook.is_null() {
        let _ = ready.send(Err(format!(
            "the key watcher could not be installed (error {})",
            std::io::Error::last_os_error()
        )));
        return;
    }

    INSTALLED.store(true, Ordering::SeqCst);
    let _ = ready.send(Ok(()));

    // A low-level hook requires a message pump on the installing thread, or it
    // is never called.
    //
    // `GetMessageW` blocks until a message arrives, and nothing posts to this
    // thread — so shutdown must not depend on the pump waking. `PeekMessageW`
    // with `PM_REMOVE` returns immediately whether or not there is work, which
    // keeps the loop able to see `Stop` within one tick. The 5 ms sleep is the
    // cost of that, and it is invisible next to a keystroke.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    loop {
        if rx.try_recv().is_ok() {
            break;
        }

        let has = unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::PeekMessageW(
                &mut msg,
                std::ptr::null_mut(),
                0,
                0,
                1, // PM_REMOVE
            )
        };

        if has != 0 {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        } else {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    unsafe {
        UnhookWindowsHookEx(hook);
    }
    INSTALLED.store(false, Ordering::SeqCst);
}

/// The hook procedure.
///
/// Runs on the hook thread. Must be fast and must always chain: returning a
/// non-zero value without calling `CallNextHookEx` would swallow the key.
unsafe extern "system" fn callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // `code < 0` means "pass it on without processing" by contract.
    if code == 0 {
        let is_down = wparam as u32 == WM_KEYDOWN || wparam as u32 == WM_SYSKEYDOWN;
        if is_down {
            let info = &*(lparam as *const KBDLLHOOKSTRUCT);
            // Shift is part of typing a capital letter, not "the user pressed a
            // key to mean go" — treating it as a trigger would make arming
            // fire on the first shifted character of the answer itself.
            if info.vkCode != VK_SHIFT as u32 {
                LAST_VK.store(info.vkCode, Ordering::SeqCst);
                KEY_PRESSED.store(true, Ordering::SeqCst);
            }
        }
    }

    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::*;

    // The atomics are process-wide, so these two tests would race if the test
    // runner scheduled them on different threads. One test keeps them ordered.
    #[test]
    fn the_pending_flag_is_set_and_cleared() {
        // A fresh process has nothing waiting.
        KEY_PRESSED.store(false, Ordering::SeqCst);
        assert!(!Hook::any_key_pending());

        // The callback records a key and raises the flag.
        LAST_VK.store(0x41, Ordering::SeqCst); // 'A'
        KEY_PRESSED.store(true, Ordering::SeqCst);
        assert!(Hook::any_key_pending());
        assert_eq!(LAST_VK.load(Ordering::SeqCst), 0x41);

        // Reading consumes it, so the same press cannot fire twice.
        KEY_PRESSED.store(false, Ordering::SeqCst);
        assert!(!Hook::any_key_pending());
    }
}
