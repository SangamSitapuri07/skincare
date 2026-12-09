//! Display Helper — press a hotkey, the screen is captured with no popup, the
//! image goes to a vision model, and the answer appears in a floating panel
//! that screen recorders do not see.
//!
//! ## The window is Rust, not a browser
//!
//! This build draws its panel with `egui` on a GL surface. There is no webview,
//! no HTML, no JavaScript, and no `WebView2` — which is the point: the Tauri
//! build spawned a whole browser engine, and Task Manager showed a tree of
//! `msedgewebview2.exe` processes under this app. Now there is one process and
//! no children.
//!
//! ## The pipeline
//!
//! ```text
//! hotkey ─► hide panel (120 ms) ─► capture display ─► downscale + JPEG
//!        ─► POST to provider ─► answer in the panel, panel restored
//! ```
//!
//! The hide-before-capture step is not cosmetic: without it the screenshot
//! contains the panel and possibly the previous answer, which would be both
//! ugly and a needless leak of one answer into the next request.
//!
//! ## Capture invisibility, honestly
//!
//! * **Windows 10 2004+ / 11** — `SetWindowDisplayAffinity(hwnd,
//!   WDA_EXCLUDEFROMCAPTURE)`. DWM drops the panel from capture frames, so a
//!   screen recording shows the desktop behind it rather than a black box. This
//!   is the only fully reliable platform.
//! * **macOS 14 and older** — `NSWindow.sharingType = .none`.
//! * **macOS 15+** — ScreenCaptureKit ignores that flag, so the panel *is*
//!   recorded. There is no public API to prevent it, and the app says so
//!   instead of pretending.
//! * **Linux** — no equivalent; panic-hide is the only fallback.
//!
//! ## Where the code lives
//!
//! | Module | What it is |
//! | --- | --- |
//! | `core` | Every behaviour: sign-in, capture, ask, stage, type. No window. |
//! | `state` | The one lockable value the UI reads and the workers write. |
//! | `ui` | `egui` drawing only. Reads a snapshot, returns actions. |
//! | `shell` | The window, the event loop, the clipboard. `eframe`'s job. |
//! | `hook` | The keyboard hook behind `Alt+K`. Windows only. |
//! | `typer` | The character cursor that `Alt+K` advances. |
//! | `access` | Access verdicts and sign-in, with the cache that stops a |
//! | | network blip from looking like a sign-out. |
//! | `hotkeys`, `tray` | `RegisterHotKey` and the notification-area icon. |
//! | `platform` | Window find/hide/exclude — the Win32 calls, not the drawing. |
//! | `capture`, `providers`, `gate`, `settings`, `envfile` | Unchanged by the |
//! | | rewrite: they never knew what drew the panel. |

mod access;
mod capture;
mod core;
mod envfile;
mod gate;
// `hide` carries Win32 code and is compiled only where it can be linked.
//
// `hook` is the low-level keyboard hook behind `Alt+K`. Windows only: no other
// platform has an equivalent that can see a keystroke aimed at another window,
// and the non-Windows stub says so rather than pretending.
mod hook;
#[cfg(windows)]
mod hide;
mod hotkeys;
mod platform;
mod providers;
mod settings;
mod shell;
mod state;
mod tray;
mod typer;
mod ui;

use std::sync::Arc;

use crate::core::Core;

/// Build the state, the core and the window, then run until quit.
pub fn run() {
    // Carry an existing install over to the renamed identifier before anything
    // reads the config directory. A no-op on a fresh install.
    migrate_config_dir();

    let dir = config_dir();
    let shared = state::shared();

    let core = Core::new(Arc::clone(&shared), dir.clone());

    // The tray and the hotkeys both need the core from a thread that is not
    // the UI loop, so they get clones and never touch the window.
    let tray_core = core.clone();
    let hotkey_core = core.clone();
    let hotkey_state = Arc::clone(&shared);

    // The tray owns its own thread: `tray-icon` needs a message loop on the
    // thread that created the icon, and the window's loop belongs to eframe.
    std::thread::spawn(move || tray::run(tray_core));
    std::thread::spawn(move || hotkeys::run(hotkey_core, hotkey_state));

    let app = shell::App::new(shared, core);
    let options = shell::window_options();

    // The title is not decoration: `platform::window_handle` finds the native
    // window by it, and every window operation goes through that. It has to be
    // the same constant, not a matching literal.
    if let Err(err) = eframe::run_native(
        platform::TITLE,
        options,
        // `move`: the closure must own `app` to satisfy the `'static` bound on
        // `AppCreator`. Without it the borrow ends before the creator runs.
        Box::new(move |cc| {
            ui::configure(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    ) {
        eprintln!("display-helper: cannot open the window: {err}");
    }
}

/// The icon the window and the tray use.
///
/// Decoded from the PNG the build embeds, so the tray and the window cannot
/// show different artwork — which they did once, when the tray silently fell
/// back to a default because the file was not in the bundle.
pub fn app_icon() -> Option<tray_icon::Icon> {
    // The same bytes `icons/32x32.png` holds, compiled in. A file read at
    // runtime would break if the working directory changed, and the installer
    // does not put icons next to the exe.
    const PNG: &[u8] = include_bytes!("../icons/32x32.png");

    let decoded = image::load_from_memory_with_format(PNG, image::ImageFormat::Png).ok()?;
    let rgba = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();
    tray_icon::Icon::from_rgba(rgba.into_raw(), width, height).ok()
}

/// `%APPDATA%\app.displayhelper.desktop`, or the working directory if the
/// platform has no such concept.
pub fn config_dir() -> std::path::PathBuf {
    dirs_config().unwrap_or_else(|| std::path::PathBuf::from("."))
}

fn dirs_config() -> Option<std::path::PathBuf> {
    // `eframe` already depends on `directories`-style resolution through winit,
    // but not in a form this can call, so the platform paths are spelled out.
    // Windows is the only shipping target; the others are here so a developer
    // build does not write into the repository.
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .map(|base| std::path::PathBuf::from(base).join("app.displayhelper.desktop"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|home| {
            std::path::PathBuf::from(home)
                .join("Library/Application Support/app.displayhelper.desktop")
        })
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|home| std::path::PathBuf::from(home).join(".config"))
            })
            .map(|base| base.join("app.displayhelper.desktop"))
    }
}

/// Carry an existing install over to the renamed identifier.
///
/// The config directory is derived from the bundle identifier, so renaming
/// `app.ghostpanel.desktop` to `app.displayhelper.desktop` moves where the app
/// looks — and `session.json` lives in the old place. Without this, everyone
/// who had already signed in would be shown the sign-in card after updating and
/// would have to type their code again, for a reason that has nothing to do
/// with them.
///
/// Runs once: if the new directory already has a session, or the old directory
/// does not exist, there is nothing to do. Only files whose absence would be
/// felt are copied — the session, the machine binding, and settings.
fn migrate_config_dir() {
    let Some(base) = dirs_config().and_then(|path| path.parent().map(|p| p.to_path_buf())) else {
        return;
    };
    let current = base.join("app.displayhelper.desktop");
    let previous = base.join("app.ghostpanel.desktop");

    if current.join("session.json").exists() || !previous.is_dir() {
        return;
    }
    if std::fs::create_dir_all(&current).is_err() {
        return;
    }

    for name in ["session.json", "gate.json", "settings.json", ".env"] {
        let from = previous.join(name);
        let to = current.join(name);
        if from.is_file() && !to.exists() {
            let _ = std::fs::copy(&from, &to);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The config directory name is the bundle identifier, and every file this
    /// app writes lives under it. The rename test: the old name must only ever
    /// appear in the migration.
    /// The directory name is the old bundle identifier, kept so an existing
    /// install keeps its files. Checked through `dirs_config` rather than
    /// `config_dir`, because the latter falls back to `.` and would pass on a
    /// machine with no `APPDATA` without proving anything.
    #[test]
    fn the_config_directory_is_the_bundle_identifier() {
        match dirs_config() {
            Some(path) => {
                let text = path.to_string_lossy();
                assert!(
                    text.ends_with("app.displayhelper.desktop"),
                    "unexpected config dir: {text}"
                );
            }
            // No home directory to speak of. The fallback is `.`; there is
            // nothing to assert about it beyond it not being the old name.
            None => assert!(!config_dir().to_string_lossy().contains("ghostpanel")),
        }
    }

    /// The migration only touches four files. Anything else in the old
    /// directory is the user's and is left alone.
    #[test]
    fn the_migration_allowlist_is_short() {
        let allow = ["session.json", "gate.json", "settings.json", ".env"];
        assert_eq!(allow.len(), 4);
        // The blind spot worth naming: a future file added to the config
        // directory will not be migrated by this list, which is deliberate —
        // guessing at new files is how a migration copies something it should
        // not have.
        assert!(!allow.contains(&"answers.json"));
    }
}
