# Ghost Panel

A desktop toggle that makes **its own window** visible on your screen but absent
from screen recordings, screen shares and screenshots.

Built with [Tauri 2](https://v2.tauri.app) + TypeScript + Vite.

> **What this is not.** It is a privacy convenience for *your own* content, not
> DRM and not a security boundary. A phone camera pointed at the monitor, a
> kernel-level capture driver, or a dump of the webview's memory will still see
> everything. Do not use it to hide content from people you are sharing your
> screen with — that is a consent problem, not a technical one.

---

## Does it actually work?

The short answer: **it works on Windows, mostly on older macOS, and it cannot be
guaranteed on macOS 15+ or Linux.** The code says so in the UI rather than
pretending.

| Platform | Mechanism | Verdict |
| --- | --- | --- |
| **Windows 10 2004+ / 11** | `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` | ✅ Reliable. The window is left out of the composited capture frame, so OBS, Snipping Tool, PrintScreen, Zoom, Teams, Meet and the Windows Graphics Capture APIs show the desktop *behind* it — not a black box. |
| **Windows 7 – 10 1909** | `WDA_MONITOR` fallback | ⚠️ Works, but captures show a black rectangle where the window is. |
| **macOS ≤ 14** | `NSWindow.sharingType = .none` | ⚠️ Blocks legacy `CGWindowList` capture. Full-screen capture and some recorders were never guaranteed. |
| **macOS 15+ (Sequoia)** | same call, now ignored | ❌ ScreenCaptureKit (QuickTime, current Zoom/OBS/Teams) records the window anyway. Apple's position: no public API prevents capture. The call still succeeds, so the app cannot detect this — see [Compatibility](#compatibility). |
| **Linux (X11 / Wayland)** | nothing exists | ❌ No compositor-level exclusion. Only the panic-hide hotkey helps. |

The one technique that works **everywhere** is the panic hide: if the window is
not on screen, it cannot be recorded. `Ctrl/Cmd + Shift + G` does exactly that,
and the tray icon brings it back.

Why not "detect the recorder and hide then"? Because there is no supported way
to ask the OS "is a capture running?" on Windows or macOS, attempting it means
identifying recorders by process name (brittle, and it breaks the moment OBS
ships an update), and the compositor flag above is strictly better where it
exists.

---

## Run it

Prerequisites: [Node](https://nodejs.org) 20+, the
[Rust toolchain](https://www.rust-lang.org/tools/install), and the platform
deps Tauri lists in its
[prerequisites guide](https://v2.tauri.app/start/prerequisites/) (on Windows:
WebView2 + MSVC build tools; on Debian/Ubuntu: `libwebkit2gtk-4.1-dev`,
`build-essential`, `libssl-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`).

```bash
npm install
npm run dev        # tauri dev — the real app
npm run build      # tauri build — bundled installer in src-tauri/target/release/bundle
```

Frontend-only checks, no Rust needed:

```bash
npm run check      # typecheck + build + 14 UI behaviour checks (jsdom)
npm run preview:web  # http://localhost:1420 to look at the panel in a browser
```

A browser tab can never hide itself from a recorder, so browser mode reports
that honestly instead of faking the toggle.

### Global hotkeys

| Keys | Action |
| --- | --- |
| `Ctrl/Cmd + Shift + G` | Hide the panel entirely (works on every platform) |
| `Ctrl/Cmd + Shift + P` | Toggle capture protection |
| `Ctrl/Cmd + Shift + Space` | Bring the panel back |

The tray icon offers the same actions, plus Quit. Closing the window hides it
rather than quitting, so panic-hide is never a one-way door.

---

## How it works

```
src-tauri/src/lib.rs     Rust: window setup, protection toggle, hotkeys, tray
src/main.ts              UI: toggle, honest status line, edge resize, drag
src/tauri.ts             typed wrapper over invoke(), browser-safe
tests/ui.test.cjs        14 checks against the built bundle with a fake backend
src-tauri/tauri.conf.json  frameless, transparent, always-on-top, contentProtected
src-tauri/capabilities/default.json  narrow permission allowlist
```

Three details worth knowing before you extend it:

1. **It is per top-level window.** `content_protected` applies to one window's
   HWND/NSWindow. Any dialog or popup you add later needs its own
   `set_content_protected(true)` call, or it will appear in recordings while the
   main panel does not.
2. **A successful call is not proof of protection.** Tauri 2 has no
   `is_content_protected()` readback (Electron does), and its setter returns
   `Ok` on *every* platform: on Linux `tao` compiles the call to a no-op, and on
   macOS 15+ the flag is set but ScreenCaptureKit ignores it. So the app tracks
   what it requested in `ProtectionState`, re-applies it on focus, and gates the
   green state on `exclusion_is_real()` — a per-platform capability check
   (Windows: yes; macOS: version < 15; Linux: no). Where exclusion is not real
   the toggle stays OFF and shows the reason, instead of a green badge for
   protection that does not exist.
3. **Affinity can be dropped by hide/show.** The tray "Show panel" path re-arms
   protection, so the window does not silently become capturable after a
   panic hide.

Some recorders (notably NVIDIA Instant Replay / ShadowPlay) react to protected
windows by stopping the recording and showing a notification. On Windows this
app uses `WDA_EXCLUDEFROMCAPTURE`, which is the quiet option, but test against
the recorders you care about.

---

## Compatibility

- **Windows 10 2004 (build 19041)+** for the clean exclusion. Older builds fall
  back to a black box.
- Windows Remote Desktop can disable DWM compositing, which disables exclusion.
- **macOS 15+** cannot be fixed from user space today. Use panic-hide.
- **Linux** has no equivalent; panic-hide only.
- Frameless windows on Linux/Wayland sometimes ignore requested positions, so
  the edge-resize code moves the window only where the compositor allows it.

---

## License

MIT
