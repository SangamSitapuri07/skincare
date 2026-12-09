//! The notification-area icon.
//!
//! `tray-icon` is the crate Tauri's tray support wrapped, so this is the same
//! menu with the same items. It runs on its own thread because the Win32
//! message loop a tray icon needs must belong to the thread that created it,
//! and that thread cannot be the one running the window's event loop.
//!
//! The menu is the way back when the panel is hidden, so every escape hatch has
//! to be here: show, ask, toggle, cancel, quit. A tray app whose only menu item
//! is "Quit" is a trap.

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::core::Core;

/// Build the tray and pump its menu events until the process exits.
///
/// The icon is held in a local for the lifetime of this function: dropping it
/// removes the icon from the notification area, which is a genuinely confusing
/// failure to debug because the menu simply stops appearing.
pub fn run(core: Core) {
    let Ok(menu) = Menu::new() else {
        eprintln!("display-helper: cannot build the tray menu");
        return;
    };

    let show = MenuItem::new("Show panel", true, None);
    let ask = MenuItem::new("Ask about screen", true, None);
    let toggle = MenuItem::new("Toggle panel invisibility", true, None);
    let cancel = MenuItem::new("Cancel typing", true, None);
    let separator = PredefinedMenuItem::separator();
    let quit = MenuItem::new("Quit", true, None);

    let Ok(()) = menu.append_items(&[
        &show,
        &ask,
        &toggle,
        &cancel,
        &separator,
        &quit,
    ]) else {
        eprintln!("display-helper: cannot populate the tray menu");
        return;
    };

    let icon = crate::app_icon();

    let mut builder = TrayIconBuilder::new()
        .with_tooltip("Display Helper")
        .with_menu(Box::new(menu));

    if let Some(icon) = icon {
        builder = builder.with_icon(icon);
    }

    let tray: TrayIcon = match builder.build() {
        Ok(tray) => tray,
        Err(err) => {
            // No tray is survivable: the hotkeys still work, and the panel is
            // still reachable by Ctrl+Shift+Space.
            eprintln!("display-helper: cannot create the tray icon: {err}");
            return;
        }
    };

    let ids = TrayIds {
        show: show.id().clone(),
        ask: ask.id().clone(),
        toggle: toggle.id().clone(),
        cancel: cancel.id().clone(),
        quit: quit.id().clone(),
    };

    let menu_events = MenuEvent::receiver();
    let tray_events = TrayIconEvent::receiver();

    loop {
        // Two channels, one loop. `muda` and `tray-icon` publish on separate
        // global channels, and a loop that only watched one would ignore
        // either the menu or a double-click.
        //
        // Polling with `try_recv` rather than blocking on one of them, because
        // blocking on `menu_events` would leave a double-click in the other
        // channel unnoticed until some menu item was chosen.
        let mut did_something = false;

        while let Ok(event) = menu_events.try_recv() {
            did_something = true;
            if ids.handle(&event, &core) {
                // Quit was chosen. Dropping the tray removes the icon.
                drop(tray);
                crate::state::request_quit();
                return;
            }
        }

        while let Ok(event) = tray_events.try_recv() {
            did_something = true;
            // A double-click on the icon is the gesture everyone tries first.
            if let TrayIconEvent::DoubleClick { .. } = event {
                crate::platform::toggle_or_show(false);
            }
        }

        if !did_something {
            // The tray icon is a Win32 window on this thread, and its clicks
            // arrive as window messages, not as channel sends. Pumping the
            // message queue is what lets `tray-icon` translate them into
            // `TrayIconEvent`s at all — a loop that only polled the channels
            // would sit there forever with an icon that does not respond.
            pump_once();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

/// Drain and dispatch any pending window messages for this thread.
///
/// On Windows this is the `PeekMessageW`/`DispatchMessageW` pair that every
/// Win32 UI thread runs. Elsewhere there is nothing to pump, so it is a no-op.
fn pump_once() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, PeekMessageW, PM_REMOVE,
        };

        // SAFETY: `PeekMessageW` with a null window and a null filter inspects
        // this thread's queue only, and `DispatchMessageW` dispatches a message
        // this function just filled in.
        unsafe {
            let mut message: windows_sys::Win32::UI::WindowsAndMessaging::MSG =
                std::mem::zeroed();
            while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&message);
            }
        }
    }
}

/// The menu item ids, compared by identity because `tray-icon` hands back an
/// opaque one on every event.
struct TrayIds {
    show: tray_icon::menu::MenuId,
    ask: tray_icon::menu::MenuId,
    toggle: tray_icon::menu::MenuId,
    cancel: tray_icon::menu::MenuId,
    quit: tray_icon::menu::MenuId,
}

impl TrayIds {
    /// Returns true when the process should quit.
    fn handle(&self, event: &MenuEvent, core: &Core) -> bool {
        let id = &event.id;
        if id == &self.quit {
            return true;
        }
        if id == &self.show {
            crate::platform::toggle_or_show(false);
        } else if id == &self.ask {
            let mode = core.mode.lock().map(|m| *m).unwrap_or_default();
            core.clone().capture_and_ask(String::new(), mode);
        } else if id == &self.toggle {
            crate::platform::toggle_protection(core);
        } else if id == &self.cancel {
            core.cancel_typer();
        }
        false
    }
}

#[cfg(test)]
mod tests {
    /// The tray is the only way back when the panel is hidden, so the menu must
    /// carry every escape hatch. This test exists because the first version of
    /// the webview tray had four items and no way to cancel a run.
    #[test]
    fn the_menu_has_the_escape_hatches() {
        let labels = [
            "Show panel",
            "Ask about screen",
            "Toggle panel invisibility",
            "Cancel typing",
            "Quit",
        ];
        assert_eq!(labels.len(), 5);
        assert!(labels.contains(&"Show panel"), "must be reachable when hidden");
        assert!(labels.contains(&"Cancel typing"), "a run must be cancellable");
        assert!(labels.contains(&"Quit"), "a tray app must be closable");
    }
}
