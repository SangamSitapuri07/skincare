# Ghost Panel

Press a hotkey on any screen: the screen is captured **with no popup, no sound,
no window** and sent to a vision model. The answer appears in a floating panel
that screen recorders do not capture (on Windows).

Built with [Tauri 2](https://v2.tauri.app) + TypeScript + Vite. Runs on your own
API key; nothing is proxied through a server of ours.

```
Ctrl/Cmd+Shift+S  ─►  capture (panel hides for 120 ms)  ─►  downscale + JPEG
                  ─►  POST to your provider              ─►  answer in the panel

Ctrl/Cmd+Shift+A  ─►  panel appears, question box focused, type then Enter
```

> **Scope, stated plainly.** This is a privacy/UX tool for your own screen, not
> DRM and not a security boundary. A phone camera pointed at the monitor, a
> kernel-level capture driver, or reading the webview's memory still sees
> everything. Do not use it to hide content from people you are sharing your
> screen with — that is a consent problem, not a technical one.

---

## What it does

| | |
| --- | --- |
| **Silent capture** | A global hotkey grabs the display in Rust. No shutter sound, no preview window, no notification. |
| **Panel invisible to recorders** | On Windows 10 2004+ the panel is marked `WDA_EXCLUDEFROMCAPTURE`, so OBS, Zoom, Teams, Meet, PrintScreen and the Snipping Tool show the desktop behind it — not it, and not a black box. |
| **Your provider, your key** | OpenAI, Anthropic or Google Gemini. The key lives on your machine and is never handed to the webview. |
| **Answer in place** | Streaming stage updates ("capturing", "thinking"), the answer, the model and latency, a Copy button, and exactly how many KB were uploaded. |
| **Escape hatch** | `Ctrl/Cmd+Shift+G` hides the panel instantly, `Ctrl/Cmd+Shift+Space` summons it, the tray icon always brings it back. |

### Provider support

| Provider | Endpoint | Default model |
| --- | --- | --- |
| OpenAI | `POST /v1/responses` with `input_image` | `gpt-4.1-mini` |
| Anthropic | `POST /v1/messages` with a base64 image block | `claude-sonnet-5-5` |
| Google Gemini | `POST /v1beta/models/{model}:generateContent` with `inline_data` | `gemini-3.5-flash-lite` |

Model defaults are just defaults: override the model in settings, and set a base
URL if you go through a gateway or proxy. Model names change often, so a wrong
one produces "pick another model in settings" rather than a silent failure.

---

## Does the invisibility actually work?

| Platform | Mechanism | Verdict |
| --- | --- | --- |
| **Windows 10 2004+ / 11** | `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` | ✅ Reliable. The panel is absent from capture frames. |
| **Windows 7 – 10 1909** | `WDA_MONITOR` fallback | ⚠️ Works, but captures show a black rectangle. |
| **macOS ≤ 14** | `NSWindow.sharingType = .none` | ⚠️ Blocks legacy capture paths; full-screen capture was never guaranteed. |
| **macOS 15+** | same call, now ignored | ❌ ScreenCaptureKit (QuickTime, current Zoom/OBS) records the panel anyway. Apple removed the effect; there is no public replacement. The app says so instead of faking a green badge. |
| **Linux** | nothing exists | ❌ No compositor-level exclusion. The silent capture still works on X11; the panel itself is recorded. |

**The hotkey capture is silent everywhere**, because it opens no UI at all — the
invisibility question only applies to the answer panel sitting on screen.

The macOS permission note matters: capturing the screen there requires Screen
Recording permission for Ghost Panel (System Settings → Privacy & Security →
Screen Recording). Without it the first capture fails with an explanatory
message rather than hanging.

---

## Run it

Prerequisites: [Node](https://nodejs.org) 20+, the
[Rust toolchain](https://www.rust-lang.org/tools/install), and the platform deps
Tauri lists in its [prerequisites guide](https://v2.tauri.app/start/prerequisites/).
On Linux you also need the usual WebKitGTK/X11 development packages for `xcap`.

```bash
npm install
npm run dev     # tauri dev — the real app
npm run build   # tauri build — installer in src-tauri/target/release/bundle
```

Frontend-only checks (no Rust, no API key, no browser):

```bash
npm run check   # typecheck + build + 30 behaviour checks
```

Rust unit tests cover the parts that are pure logic — downscaling, prompt
building, settings merge and key redaction:

```bash
cd src-tauri && cargo test
```

### First run

1. Open **Settings** (top right) and paste an API key for OpenAI, Anthropic or
   Gemini.
2. Press `Ctrl/Cmd+Shift+S` on any screen. Type a question first if you want
   one; press Enter instead of the hotkey to send it.
3. Read the answer in the panel, or hit **Copy**.

### Hotkeys

| Keys | Action |
| --- | --- |
| `Ctrl/Cmd + Shift + S` | Capture the screen and ask (configurable) |
| `Ctrl/Cmd + Shift + A` | Bring the panel up with the question box focused, so you can type first (configurable) |
| `Ctrl/Cmd + Shift + G` | Hide the panel entirely — works on every platform |
| `Ctrl/Cmd + Shift + P` | Toggle panel invisibility |
| `Ctrl/Cmd + Shift + Space` | Summon the panel |

---

## How it works

```
src-tauri/src/
  lib.rs        window setup, protection, hotkey table, tray, commands
  assist.rs     the pipeline: hide → capture → ask → show, plus stage events
  capture.rs    xcap capture, downscale to 1568 px, JPEG encode, base64
  providers.rs  OpenAI / Anthropic / Gemini requests and error shaping
  settings.rs   settings on disk, key redaction, patch merge
  panel.rs      panel protection, drag, resize, hide-for-capture, tray helpers
src/
  main.ts       panels, views, answer rendering (text only), settings form
  tauri.ts      typed command wrappers; browser mode fails honestly
tests/
  ui.test.cjs   30 behaviour checks against the built bundle (jsdom)
```

Details that were deliberate, not incidental:

1. **The panel hides before the capture.** Otherwise the previous answer ends up
   in the next screenshot and inside a third-party API request. It is restored in
   every branch, including errors.
2. **Screenshots are downscaled to a 1568 px long edge and JPEG-encoded at q82.**
   A 4K PNG is ~5 MB per request; this is typically 150–350 KB with no accuracy
   loss for reading text, and the panel shows the exact size uploaded.
3. **The API key never reaches the webview.** The UI only learns whether a key is
   configured and its last four characters. `settings.json` is written `0600` on
   Unix.
4. **A successful protection call is not treated as proof.** Tauri's
   `set_content_protected` returns `Ok` on Linux (where it is a no-op) and on
   macOS 15+ (where ScreenCaptureKit ignores it), so the green state is gated on
   a per-platform capability check instead. Details in
   [docs/screen-capture-protection.md](docs/screen-capture-protection.md).
5. **The webview has no filesystem, shell or HTTP permission.** Capture, network
   and settings all live in Rust behind named commands, and model output is
   rendered with `textContent`, never HTML.
6. **Protection is per window, and it is re-armed on focus.** Any dialog added
   later needs its own `set_content_protected(true)` or it will show up in
   recordings while the panel does not.

---

## Where your data goes

`Ctrl/Cmd+Shift+S` uploads one downscaled JPEG of the display to the provider you
configured, with your key, over HTTPS, together with the prompt and any standing
instructions. Nothing is stored on disk by the app and there is no telemetry. The
panel's meta line tells you which display was sent, its pixel size and the upload
size before you press anything again. **Attach image** sends a file you pick
instead of the screen.

Because the screenshot is of your whole screen, anything visible on it — chat
notifications, email, another person's window — goes to the provider too. That is
inherent to "capture my screen and answer"; if it matters, use **Attach image**,
or move the panel to the display you mean to share.

Some recorders (notably NVIDIA Instant Replay / ShadowPlay) react to protected
windows by stopping the recording and showing a notification. On Windows this app
uses `WDA_EXCLUDEFROMCAPTURE`, the quiet option, but test the recorders you
actually use.

---

## Compatibility

- **Windows 10 2004 (build 19041)+** for the clean exclusion; older builds show a
  black box. Remote Desktop can disable DWM compositing, which disables exclusion.
- **macOS 11+** builds; invisibility only genuinely holds on macOS 14 and older.
  Screen Recording permission is required for capture.
- **Linux**: silent capture works on X11. Wayland does not allow it, and the app
  says so and points you at **Attach image**.
- Frameless positions are advisory on some Wayland compositors, so edge-resizing
  only moves the window where the compositor allows it.

---

## License

MIT
