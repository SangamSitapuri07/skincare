//! Global hotkeys, registered directly instead of through a Tauri plugin.
//!
//! `global-hotkey` is the crate the Tauri plugin wrapped, so the mechanism is
//! unchanged: `RegisterHotKey` on Windows, an X11 grab on Linux, a Carbon
//! hotkey on macOS. What changed is that the handler now calls [`Core`] rather
//! than dispatching a string through a webview, so there is one less moving
//! part between a keypress and the capture.
//!
//! ## Why the table is data
//!
//! The webview version had a `hotkeys_for()` that returned `(Shortcut, action)`
//! pairs and an `action_for()` that looked a pressed shortcut back up. That
//! indirection existed because the UI could rebind two of the keys. Now the
//! pairs are registered and handled in one place, and the rebind path updates
//! the stored settings and calls [`reload`] — no string dispatch, no second
//! lookup, and no way for the table and the handler to disagree.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

use crate::core::Core;
use crate::providers::Mode;
use crate::state::{Shared, View};

/// What a key does. An enum rather than a string: a typo is a compile error
/// instead of a silent no-op at runtime, which is what happened twice in the
/// webview version's `dispatch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    TogglePanel,
    Capture,
    Stage,
    Send,
    Debug,
    ModeQuick,
    ModeDebug,
    ModeExplain,
    ModeTranslate,
    Typing,
    ResetTyping,
    PauseTyping,
    ArmAnyKey,
    ToggleHideWindow,
    Shortcuts,
    Dim,
    Hide,
    CancelTyping,
    Protect,
    Summon,
    Quit,
}

impl Action {
    /// The action a key code maps to, or `None` if this build does not bind it.
    pub fn describe(self) -> &'static str {
        match self {
            Action::TogglePanel => "toggle the panel",
            Action::Capture => "capture the screen",
            Action::Stage => "stage a screenshot",
            Action::Send => "send the staged screenshots",
            Action::Debug => "debug the code on screen",
            Action::ModeQuick => "quick mode",
            Action::ModeDebug => "debug mode",
            Action::ModeExplain => "explain mode",
            Action::ModeTranslate => "translate mode",
            Action::Typing => "typing controls",
            Action::ResetTyping => "reset the typing state",
            Action::PauseTyping => "pause typing",
            Action::ArmAnyKey => "arm typing",
            Action::ToggleHideWindow => "toggle window hiding",
            Action::Shortcuts => "show the shortcuts",
            Action::Dim => "dim the panel",
            Action::Hide => "hide the panel",
            Action::CancelTyping => "cancel typing",
            Action::Protect => "toggle capture protection",
            Action::Summon => "bring the panel back",
            Action::Quit => "quit",
        }
    }

    /// The mode this action selects, if it is one of the four solver modes.
    pub fn mode(self) -> Option<Mode> {
        match self {
            Action::ModeQuick => Some(Mode::Quick),
            Action::ModeDebug => Some(Mode::DebugCode),
            Action::ModeExplain => Some(Mode::Explain),
            Action::ModeTranslate => Some(Mode::Translate),
            _ => None,
        }
    }
}

/// One binding: the combination and what it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    pub hotkey: HotKey,
    pub action: Action,
}

fn key(code: Code, modifiers: Option<Modifiers>) -> HotKey {
    HotKey::new(modifiers, code)
}

fn alt(code: Code) -> HotKey {
    key(code, Some(Modifiers::ALT))
}

fn ctrl_shift(code: Code) -> HotKey {
    key(code, Some(Modifiers::CONTROL | Modifiers::SHIFT))
}

/// The fixed table, plus the two rebindable keys from settings.
///
/// `Ctrl+Shift` for anything that touches the screen or the model, `Alt` for
/// the "no capture" actions — the same rule the webview version used, and the
/// reason a reflexive `Ctrl+X` in another app cannot fire a capture.
pub fn table(capture: Option<HotKey>, ask: Option<HotKey>) -> Vec<Binding> {
    let mut out: Vec<Binding> = Vec::new();

    // The two the user can rebind. `ask` defaults to Alt+/ being unavailable,
    // so an unparsable or duplicate binding is simply absent rather than an
    // error at startup.
    if let Some(hotkey) = capture {
        out.push(Binding { hotkey, action: Action::Capture });
    }
    if let Some(hotkey) = ask {
        out.push(Binding { hotkey, action: Action::Summon });
    }

    // The single toggle: the same key raises and dismisses.
    out.push(Binding { hotkey: alt(Code::Slash), action: Action::TogglePanel });

    // Screenshot pipeline.
    out.push(Binding { hotkey: ctrl_shift(Code::KeyS), action: Action::Capture });
    out.push(Binding { hotkey: ctrl_shift(Code::KeyM), action: Action::Stage });
    out.push(Binding { hotkey: ctrl_shift(Code::KeyD), action: Action::Send });
    out.push(Binding { hotkey: ctrl_shift(Code::KeyE), action: Action::Debug });

    // Solver modes, one key each.
    out.push(Binding { hotkey: alt(Code::Digit1), action: Action::ModeQuick });
    out.push(Binding { hotkey: alt(Code::Digit2), action: Action::ModeDebug });
    out.push(Binding { hotkey: alt(Code::Digit3), action: Action::ModeExplain });
    out.push(Binding { hotkey: alt(Code::Digit4), action: Action::ModeTranslate });

    // Session controls.
    out.push(Binding { hotkey: ctrl_shift(Code::KeyT), action: Action::Typing });
    out.push(Binding { hotkey: ctrl_shift(Code::KeyR), action: Action::ResetTyping });
    out.push(Binding { hotkey: alt(Code::KeyC), action: Action::PauseTyping });

    // Press any key to type.
    out.push(Binding { hotkey: alt(Code::KeyK), action: Action::ArmAnyKey });
    out.push(Binding { hotkey: alt(Code::KeyN), action: Action::ToggleHideWindow });

    // Appearance and help.
    out.push(Binding { hotkey: alt(Code::KeyH), action: Action::Shortcuts });
    out.push(Binding { hotkey: alt(Code::KeyZ), action: Action::Dim });

    // Escape hatches.
    out.push(Binding { hotkey: ctrl_shift(Code::KeyG), action: Action::Hide });
    out.push(Binding { hotkey: ctrl_shift(Code::KeyX), action: Action::CancelTyping });
    out.push(Binding { hotkey: ctrl_shift(Code::KeyP), action: Action::Protect });
    out.push(Binding { hotkey: ctrl_shift(Code::Space), action: Action::Summon });
    out.push(Binding { hotkey: ctrl_shift(Code::KeyQ), action: Action::Quit });

    out
}

/// The live registration, replaced wholesale when settings change.
static MANAGER: OnceLock<Mutex<Option<GlobalHotKeyManager>>> = OnceLock::new();
static LOOKUP: OnceLock<Mutex<HashMap<u32, Action>>> = OnceLock::new();

fn lookup() -> &'static Mutex<HashMap<u32, Action>> {
    LOOKUP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn manager() -> &'static Mutex<Option<GlobalHotKeyManager>> {
    MANAGER.get_or_init(|| Mutex::new(None))
}

/// Register everything in the table, replacing whatever was registered before.
///
/// Called once at startup and again after a settings change. Unregistering
/// first matters: `RegisterHotKey` fails for an already-registered combination,
/// and the first version of the webview app logged a spurious error on every
/// launch because of it.
pub fn reload(core: &Core) -> Result<usize, String> {
    let stored = core.stored();
    let capture = crate::settings::parse_hotkey(&stored.capture_hotkey);
    let ask = crate::settings::parse_hotkey(&stored.ask_hotkey);

    let mut guard = manager()
        .lock()
        .map_err(|_| "the hotkey manager lock is poisoned".to_string())?;

    if guard.is_none() {
        let created = GlobalHotKeyManager::new()
            .map_err(|e| format!("cannot register global hotkeys: {e}"))?;
        *guard = Some(created);
    }
    let manager = guard.as_ref().expect("just created");

    // Start from nothing so a rebind cannot leave the old key live.
    let existing: Vec<u32> = lookup()
        .lock()
        .map(|map| map.keys().copied().collect())
        .unwrap_or_default();
    for id in existing {
        let _ = manager.unregister_id(id);
    }

    let mut map = lookup().lock().map_err(|_| "the lookup lock is poisoned".to_string())?;
    map.clear();

    let mut registered = 0;
    // First registration wins, exactly as `hotkeys_for` did: the user's capture
    // key may coincide with a fixed entry, and registering both would fail.
    let mut seen: Vec<HotKey> = Vec::new();
    for binding in table(capture, ask) {
        if seen.contains(&binding.hotkey) {
            continue;
        }
        seen.push(binding.hotkey);

        match manager.register(binding.hotkey) {
            Ok(()) => {
                map.insert(binding.hotkey.id(), binding.action);
                registered += 1;
            }
            Err(err) => {
                // A combination another program owns is not fatal: the rest of
                // the table still works, and the panel is reachable by tray.
                eprintln!(
                    "display-helper: cannot register the hotkey for {}: {err}",
                    binding.action.describe()
                );
            }
        }
    }

    Ok(registered)
}

/// The hotkey thread: block on the receiver and apply whatever arrived.
pub fn run(core: Core, shared: Shared) {
    if let Err(err) = reload(&core) {
        eprintln!("display-helper: {err}");
        return;
    }

    let receiver = GlobalHotKeyEvent::receiver();

    loop {
        let Ok(event) = receiver.recv() else {
            // The channel closed, which means the manager was dropped. Nothing
            // can arrive after this, so the loop is finished.
            return;
        };
        if event.state != HotKeyState::Pressed {
            continue;
        }

        let action = lookup()
            .lock()
            .ok()
            .and_then(|map| map.get(&event.id).copied());

        let Some(action) = action else { continue };

        if matches!(action, Action::Quit) {
            crate::state::request_quit();
            continue;
        }

        apply(&core, &shared, action);
    }
}

/// Do one action. Split out so it can be tested without a keyboard.
pub fn apply(core: &Core, shared: &Shared, action: Action) {
    // A mode selection is a setting, not a request: remember it so the next
    // plain capture uses the same instruction.
    if let Some(mode) = action.mode() {
        if let Ok(mut slot) = core.mode.lock() {
            *slot = mode;
        }
        if let Ok(mut state) = shared.lock() {
            state.toast(format!("{} mode. Capture to ask.", mode.label()), false);
        }
        return;
    }

    match action {
        Action::TogglePanel | Action::Summon | Action::Hide => {
            // The window is owned by the shell; these set a flag it polls.
            if let Ok(mut state) = shared.lock() {
                match action {
                    Action::Hide => state.hide_requested = true,
                    _ => state.hide_requested = false,
                }
            }
            crate::platform::toggle_or_show(action == Action::TogglePanel);
        }
        Action::Capture => {
            let question = shared
                .lock()
                .map(|state| state.inputs.question.clone())
                .unwrap_or_default();
            let mode = core.mode.lock().map(|m| *m).unwrap_or_default();
            core.clone().capture_and_ask(question, mode);
        }
        Action::Stage => core.clone().stage_shot(),
        Action::Send => {
            let question = shared
                .lock()
                .map(|state| state.inputs.question.clone())
                .unwrap_or_default();
            let mode = core.mode.lock().map(|m| *m).unwrap_or_default();
            core.clone().send_staged(question, mode);
        }
        Action::Debug => core.clone().ask_last_shot(Mode::DebugCode),
        Action::ArmAnyKey => match core.arm_typer() {
            Ok(_) => {
                let typer = Arc::clone(&core.typer);
                let finished = core.clone();
                std::thread::spawn(move || {
                    crate::hook::run_session(typer);
                    // The session ended — by exhaustion, Cancel, or the idle
                    // deadline. One call clears the panel's armed counter.
                    finished.typing_finished();
                });
            }
            Err(err) => core.notify(err, true),
        },
        Action::CancelTyping => core.cancel_typer(),
        Action::PauseTyping => {
            let paused = if core.typer.is_paused() {
                core.typer.resume()
            } else {
                core.typer.pause()
            };
            core.notify(
                if paused {
                    "Typing paused. Alt+C to resume."
                } else {
                    "Typing resumed."
                },
                false,
            );
        }
        Action::Shortcuts => {
            if let Ok(mut state) = shared.lock() {
                state.view = View::Shortcuts;
            }
        }
        Action::Dim => {
            if let Ok(mut state) = shared.lock() {
                state.dim = !state.dim;
            }
        }
        Action::Protect => crate::platform::toggle_protection(core),
        Action::ToggleHideWindow => crate::platform::toggle_window_hiding(core),
        // `Ctrl+Shift+T` is "start a typing session", not "focus the question
        // box" — the webview version had the same meaning. `Alt+K` is the only
        // arm path; this one just says so, because a user who presses it
        // expecting typing to begin should not be left guessing.
        Action::Typing => {
            let has_answer = !core.last_answer_text().trim().is_empty();
            if has_answer {
                core.notify("Press Alt+K, then any key to type.", false);
            } else {
                core.notify("There is no answer to type yet. Capture first.", true);
            }
        }
        // `Ctrl+Shift+R` clears the panel back to a fresh state.
        Action::ResetTyping => {
            core.cancel_typer();
            core.clear_staged();
            if let Ok(mut state) = shared.lock() {
                state.inputs.question.clear();
                state.answer.text.clear();
                state.answer.error.clear();
                state.stage = crate::state::Stage::Idle;
            }
            core.notify("Reset.", false);
        }
        Action::Quit => crate::state::request_quit(),
        // Handled above.
        Action::ModeQuick | Action::ModeDebug | Action::ModeExplain | Action::ModeTranslate => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every binding in the table has a distinct combination, because
    /// `RegisterHotKey` fails for a duplicate and the failure is per-key: the
    /// second one silently does nothing at runtime.
    #[test]
    fn no_two_fixed_bindings_share_a_combination() {
        let bindings = table(None, None);
        let mut seen: Vec<HotKey> = Vec::new();
        for binding in &bindings {
            assert!(
                !seen.contains(&binding.hotkey),
                "{:?} is bound twice",
                binding.action
            );
            seen.push(binding.hotkey);
        }
    }

    /// `Alt+K` must be there, and must be the press-any-key action rather than
    /// anything else.
    #[test]
    fn alt_k_is_the_arm_key() {
        let bindings = table(None, None);
        let found = bindings
            .iter()
            .find(|binding| binding.hotkey == alt(Code::KeyK))
            .expect("Alt+K must be registered");
        assert_eq!(found.action, Action::ArmAnyKey);
    }

    /// `Ctrl+Shift+Y` was removed on purpose. This is the regression guard: a
    /// future edit that adds it back should fail a test, not ship.
    #[test]
    fn ctrl_shift_y_is_not_bound() {
        let bindings = table(None, None);
        let removed = ctrl_shift(Code::KeyY);
        assert!(
            !bindings.iter().any(|binding| binding.hotkey == removed),
            "Ctrl+Shift+Y was removed; Alt+K is the only typing trigger"
        );
    }

    /// The four modes map to the four instructions, and nothing else does.
    #[test]
    fn only_the_mode_keys_carry_a_mode() {
        assert_eq!(Action::ModeQuick.mode(), Some(Mode::Quick));
        assert_eq!(Action::ModeDebug.mode(), Some(Mode::DebugCode));
        assert_eq!(Action::ModeExplain.mode(), Some(Mode::Explain));
        assert_eq!(Action::ModeTranslate.mode(), Some(Mode::Translate));
        for other in [Action::Capture, Action::ArmAnyKey, Action::Quit, Action::Dim] {
            assert_eq!(other.mode(), None, "{other:?} must not select a mode");
        }
    }

    /// Every action has a description, since it goes into the registration
    /// error message the user sees when another program owns the combination.
    #[test]
    fn every_action_describes_itself() {
        let actions = [
            Action::TogglePanel, Action::Capture, Action::Stage, Action::Send,
            Action::Debug, Action::ModeQuick, Action::ModeDebug, Action::ModeExplain,
            Action::ModeTranslate, Action::Typing, Action::ResetTyping, Action::PauseTyping,
            Action::ArmAnyKey, Action::ToggleHideWindow, Action::Shortcuts, Action::Dim,
            Action::Hide, Action::CancelTyping, Action::Protect, Action::Summon, Action::Quit,
        ];
        for action in actions {
            assert!(!action.describe().is_empty(), "{action:?} has no description");
        }
    }

    /// The user's capture key can be rebound to something the fixed table also
    /// uses. The table must still list both, and `reload` de-duplicates — the
    /// first one wins, which is the user's.
    #[test]
    fn a_rebound_capture_key_comes_first() {
        let rebound = alt(Code::KeyZ);
        let bindings = table(Some(rebound), None);
        assert_eq!(bindings[0].hotkey, rebound);
        assert_eq!(bindings[0].action, Action::Capture);
    }
}
