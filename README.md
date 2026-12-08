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
| **Silent capture** | A global hotkey grabs the display in Rust. No shutter sound, no preview window, no notification, and no GDI `BitBlt` for anti-cheat to hook. |
| **Panel invisible to recorders** | On Windows 10 2004+ the panel is marked `WDA_EXCLUDEFROMCAPTURE`, so OBS, Zoom, Teams, Meet, PrintScreen and the Snipping Tool show the desktop behind it — not it, and not a black box. |
| **No key on your machine** | The default is the hosted server: sign in with an 8-digit code and the provider key stays on the server. A `.env` is optional, and a key in it is ignored unless you also set `GHOST_PROVIDER` to that provider. |
| **Answer in place** | Streaming stage updates ("capturing", "thinking"), the answer, the model and latency, a Copy button, and exactly how many KB were uploaded. |
| **Runs in the background** | Nothing on screen at launch. `Alt+/` raises the panel, `Alt+/` dismisses it, the tray icon always brings it back. |

### Provider support

| Provider | `.env` variable | Endpoint | Default model |
| --- | --- | --- | --- |
| **Groq** (default) | `GROQ_API_KEY` | `POST /openai/v1/chat/completions` with `image_url` | `qwen/qwen3.8-27b` |
| Google Gemini | `GEMINI_API_KEY` | `POST /v1beta/models/{model}:generateContent` with `inline_data` | `gemini-3.5-flash-lite` |
| OpenAI | `OPENAI_API_KEY` | `POST /v1/responses` with `input_image` | `gpt-4.1-mini` |
| Anthropic | `ANTHROPIC_API_KEY` | `POST /v1/messages` with a base64 image block | `claude-sonnet-5-5` |
| **Ghost Panel (hosted)** | none — the sign-in token | `POST /chat` on `GHOST_BASE_URL` | server decides |

Model defaults are just defaults: override the model in settings or with
`GHOST_MODEL`, and set `GHOST_BASE_URL` if you go through a gateway or proxy.
Model names change often, so a wrong one produces "pick another model in
settings" rather than a silent failure.

A note on Groq specifically, since it is the default: Groq retired its Llama 4
vision models (`llama-4-scout` on 2026-07-17, `llama-4-maverick` on 2026-03-09),
and the models nominated as their replacements (`openai/gpt-oss-120b`,
`gpt-oss-20b`) read text only — a screenshot sent to them fails. `qwen/qwen3.8-27b`
is image-capable, so that is the default. It accepts up to 3 images at 2048
tokens each, well inside what this app sends (one downscaled JPEG).

---

## Signing in

On first launch the panel shows a **code** and **password** card. Enter the pair
you were given and it stays signed in; press the power button in the panel
header to sign this install out.

What you were given:

| | |
| --- | --- |
| Code | eight digits, e.g. `54805760` |
| Password | 14 characters, no `0/o/1/i/l` so it survives being read out |

There is no key to install and no `.env` to fill in. Everyone shares one
server-side key; the code is how usage is counted and how access is withdrawn.

### If you are the one running it

`GHOST_API_BASE` in `.env` points a development build at a different server. A
release build bakes the endpoint in instead (see
[On reverse engineering](#on-reverse-engineering)), so people you send the exe
to have nothing to configure.

```bash
cp .env.example .env
# then edit .env:
#   GHOST_API_BASE=https://your-project.supabase.co/functions/v1/skincare
```

`GHOST_PROVIDER` picks the provider. **The default is `hosted`**, including for
a self-hosted build — leaving the file empty is a valid configuration. The
direct providers (`groq`, `gemini`, `openai`, `anthropic`) are for development
and need the provider named *and* its key present:

```env
GHOST_PROVIDER=groq
GROQ_API_KEY=gsk_...
```

A key **on its own does nothing**. `GROQ_API_KEY=...` without `GHOST_PROVIDER`
resolves to `hosted`, which never reads a key — the app says so at startup
rather than leaving it to be discovered from a failed request:

### Personal install: hosted mode

The default build assumes you are signing in, and signs every request through
the server. That is the mode to use on your own laptop: **no provider key on
your machine at all**, and your quota still counted.

`.env` next to the exe (or in the app config directory):

```env
GHOST_PROVIDER=hosted
GHOST_BASE_URL=https://auwcmcfsdacwallwmgfk.supabase.co/functions/v1/skincare
```

Then launch, sign in with your code and password, and ask. What happens on each
question:

1. The panel reads `session.json` for the token the sign-in issued.
2. `POST /chat` goes out with that token — no `GROQ_API_KEY` on the machine.
3. The server checks the account is enabled, has quota left, and calls Groq
   with the server-side key.
4. The answer comes back with the usage recorded against your code.

What this buys you over `GHOST_PROVIDER=groq` with a local key:

| | Local key (`groq`) | Hosted |
| --- | --- | --- |
| Provider key on your disk | yes | **no** |
| Quota / usage recorded | no | **yes** |
| Kill switch from the dashboard | no | **yes** |
| Works with no internet | **yes** | no |
| Needs the server to be up | no | **yes** |

The two errors that look like something else and are not:

| Panel says | What actually happened |
| --- | --- |
| `Your session expired` | 401 — sign in again |
| `This code has been disabled` | 403 — the account was revoked in the dashboard |
| `daily limit reached … Resets at …` | 429 — quota, not a network fault |

`GHOST_MODEL` is optional in hosted mode: leave it unset and the server picks,
set it and the server is told which model you want (it still caps `max_tokens`).

#### Setting the server-side key once

```bash
supabase secrets set GROQ_API_KEY=gsk_... --project-ref auwcmcfsdacwallwmgfk
```

Without it, `/chat` answers `server is missing GROQ_API_KEY` and every hosted
request fails. Local-key mode is unaffected.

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

### Can a website or an anti-cheat tell that it was screenshotted?

Two different questions hide behind that one, and they have different answers.

**Can it be detected the way Windows screenshots are normally detected?** No.
That is a concrete change in this version. Until 0.2 the Windows capture used
GDI `GetWindowDC` + `BitBlt`, and `BitBlt` is exactly the function anti-cheat and
proctoring software hooks — Vanguard, FairFight, PunkBuster and Ricochet are
documented as hooking `gdi32!BitBlt` both to notice screenshots and to strip
overlays out of them. A browser page cannot hook anything at that level, but it
can infer a capture from the side effects.

Version 0.3 captures on Windows through **Windows.Graphics.Capture**
(`GraphicsCaptureItemInterop::CreateForMonitor`). That path has no per-process
`BitBlt` call to hook: the frame is handed to the app by the DWM compositor
through a D3D device, and the hook that would catch a GDI grab is never reached.
There is no API that reports "a capture session is reading your monitor" that a
page or a game can subscribe to.

**Is it undetectable?** No, and claiming otherwise would be dishonest. Limits
that exist outside this app's control:

| What | Why the app cannot do anything about it |
| --- | --- |
| **Windows 11 22H2+ capture indicator** | Windows can show a border around the captured area or a "you are being recorded" indicator. It is an opt-out only for accessibility tools signing a UIAccess declaration — not for a normal app. |
| **Secure desktop / DRM** | UAC prompts, the lock screen, Netflix-in-a-protected-surface are simply not captured; you get a failure, not a bypass. |
| **Kernel-level anti-cheat** | A driver can screenshot the whole desktop including this process, and can see that a process is holding a capture session. Nothing running in user mode hides from that. |
| **Registered hotkeys** | `Ctrl+Shift+S` is registered with the OS, so another program that enumerates registered hotkeys can see it exists. The keystroke itself is not injected or hooked. |
| **Anything looking at focus** | Taking a screenshot does not steal focus, but the panel appearing does. Turn on capture-target "front window" if you want the app itself never to be the subject. |
| **Proctoring browsers** | They watch keyboard shortcuts and `document.visibilitychange`. This app never presses PrintScreen and never touches the page, so those heuristics see nothing — but a proctored exam still forbids this, and that is a rules question, not a technical one. |

The short version: **silent, and no longer using the API that anti-cheat looks
for — but "silent" is not "invisible to a kernel driver", and this app does not
ship a driver.**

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
npm run check   # typecheck + build + 95 behaviour checks
```

Rust unit tests cover the parts that are pure logic — downscaling, prompt
building, `.env` resolution and provider selection:

```bash
cd src-tauri && cargo test
```

### First run

1. Put `GROQ_API_KEY=...` in `.env` (see [API keys](#api-keys-put-them-in-env)).
   That is the only place the app reads it from.
2. Press `Ctrl/Cmd+Shift+S` on any screen. Type a question first if you want
   one; press Enter instead of the hotkey to send it.
3. Read the answer in the panel, or hit **Copy**.

### Hotkeys

The app launches **with nothing on screen**. `Alt+/` is the only way in, and the
same key dismisses it.

| Keys | Action |
| --- | --- |
| `Alt + /` | **Show / hide the panel.** Raise it, or dismiss it if it is up. |
| `Ctrl/Cmd + Shift + S` | Capture the screen and ask (rebindable) |
| `Ctrl/Cmd + Shift + D` | Send the last capture to the AI — no second screenshot |
| `Ctrl/Cmd + Shift + E` | Debug the code on screen: bug, line, corrected snippet |
| `Ctrl/Cmd + Shift + M` | Stage another screenshot, up to 3, without asking yet |
| `Ctrl/Cmd + Shift + Y` | Auto-type the answer: arms, press again to type |
| `Ctrl/Cmd + Shift + X` | Cancel a pending or in-progress typing run |
| `Ctrl/Cmd + Shift + T` | Start / pause typing into the question box |
| `Ctrl/Cmd + Shift + R` | Reset the question box and the answer |
| `Alt + H` | The shortcut list, in the panel |
| `Alt + Z` | Dim mode — fade the panel to read what is underneath |
| `Ctrl/Cmd + Shift + Q` | Quit |
| `Ctrl/Cmd + Shift + A` | Bring the panel up with the question box focused (rebindable) |
| `Ctrl/Cmd + Shift + G` | Hide — same as `Alt+/`, kept because it is muscle memory |
| `Ctrl/Cmd + Shift + P` | Toggle recording invisibility |
| `Ctrl/Cmd + Shift + Space` | Summon the panel |

`Ctrl+Shift+D` and `Ctrl+Shift+E` send what you have staged rather than
capturing again. That is deliberate: if you looked at a frame and decided to ask
something else about it, sending a *new* frame would answer a different question
than the one you were looking at. Nothing is cached to disk — staged frames live
in memory only, and only until the app exits.

### Several screenshots in one question

Some questions need more than one frame: the chat on one window, the code in
another, the error in a third. Press `Ctrl+Shift+M` to stage a frame without
asking. The panel shows `2 of 3 screenshots staged`. Press `Ctrl+Shift+D` to
send them all in a single request, or `Ctrl+Shift+E` to send them to the debug
prompt.

The limit is **3**, because that is Groq's ceiling for vision requests and it is
the tightest of the four providers. The app refuses to stage a fourth rather than
silently dropping it, and trims to the first three before sending if the buffer
somehow exceeds that.

Staging is explicit, not automatic. A normal `Ctrl+Shift+S` does not add to the
buffer — otherwise every capture during ordinary use would quietly become part
of your next request.

### Auto-typing the answer

There are two typing paths and they are deliberately different.

#### `Alt+K` — press any key to type

Press `Alt+K`, then press **any key** and the answer types itself.

This is the fast path. You press `Alt+K`, click into the chat box, and press a
letter — that letter lands in the box as normal, and typing starts behind it.
You never have to remember a second shortcut, and you do not have to press the
same combination twice.

It works because of a `WH_KEYBOARD_LL` hook, which is the same API keyloggers
use — so it is worth being precise about what is and is not happening:

| | |
| --- | --- |
| **When it exists** | Only between `Alt+K` and the next keypress. Between runs there is no hook installed at all. |
| **What it reads** | Whether the event is a key-down, whether it was synthesised, and the virtual-key code. Enough to answer one yes/no question. |
| **What it stores** | Nothing. No key is buffered, logged, or sent anywhere. |
| **Does it swallow the key** | No. Every event is passed on, so your keystroke reaches your window. |
| **Modifier keys** | `Ctrl`, `Shift`, `Alt`, `Win` alone do **not** trigger — they are usually the start of a shortcut aimed at the target window. |
| **Re-arming** | Pressing `Alt+K` again while armed cancels. |
| **Deadline** | It gives up after 8 seconds and says so. An arm cannot outlive your intent. |
| **Its own output** | Synthetic keystrokes are tagged by Windows and never re-trigger it. |

`Ctrl+Shift+X`, the tray's **Cancel typing**, or dismissing the panel with
`Alt+/` all cancel an armed wait immediately.

#### `Ctrl+Shift+Y` — two presses

Focus the target window, press `Ctrl+Shift+Y`. Nothing is typed yet. Press it
again and it types. This path uses `RegisterHotKey` and no hook of any kind, so
it is the one that works on every platform and the one to use if you would
rather not have a keyboard hook installed even briefly.

The panel draws a border while either path is armed, so the state is visible
whether or not you remember pressing anything.

#### Limits of both

| Limit | Why |
| --- | --- |
| It types, it does not paste | Synthetic keystrokes go to whatever window has focus. There is no API that pastes into an arbitrary application, and no keyboard hook can add one. |
| Newlines are sent as real `Return` presses | enigo's `text()` stops at the first `\n` and drops the rest, so the answer goes line by line. The final line has no trailing `Return`, so the app never submits on your behalf. |
| Control characters are stripped | A stray `ESC` from a model answer must not reach a terminal. `\n` and `\t` are the only control characters kept. |
| 20,000 character ceiling | Long enough for any real answer, small enough that a misfire into the wrong window cannot paste a novel into a chat box. |

`Alt+K` needs Windows. There is no equivalent elsewhere that can see a keystroke
aimed at another window, and the app says so instead of showing a setting that
does nothing — `Ctrl+Shift+Y` is the path on Linux and macOS.

### Leaving auto-typer mode

Typing is linked to the panel rather than floating free:

| Action | Effect |
| --- | --- |
| `Ctrl/Cmd + Shift + X` | Cancel — armed, waiting, or mid-run |
| **Stop** button | Same thing, visible only while armed |
| **Tray → Cancel typing** | Works while the panel is hidden |
| `Alt + /` (dismiss the panel) | Disarms the typer and says so |
| `Alt + K` while armed | Cancels the wait |

That last group is the important part. An arm is a short-lived, visible state:
the panel shows it, `Alt+K` toggles it off, and it expires on its own. An
invisible "armed" state that survives until some later keypress would type a
stale answer into whatever happened to have focus, so every exit cancels.

What it will never type is anything except the model's answer. The text comes
from `LastAnswer`, which is written in exactly two places (the single-shot and
the multi-shot completion), so panel labels, error messages and hotkey notices
cannot reach the typer.

### A note on `Alt` hotkeys

`RegisterHotKey` does not swallow the keystroke. When you press `Alt+/`, the
focused app **also** receives `Alt+/` — usually harmless, but if an app you use
has an `Alt+/` binding, you will trigger both. `Ctrl+Shift` combinations have the
same property. This is a Windows constraint on registered hotkeys, not something
this app can suppress. `Alt+K` does install a low-level keyboard hook, but only
for the eight seconds between the press and your next keystroke, and it is a
listener that passes everything through rather than a filter.

### The panel

It is deliberately small (320×320 by default, ~3.3 in) and near-white with no
accent colour: a text box, an answer, and a row of buttons. There is no provider
name, model name or latency readout on screen, and no settings screen behind it —
the panel has exactly two views, the answer and the `Alt+H` shortcut list.

Setting something up means editing `.env`. That is the point: one documented
file, no form that can disagree with it, and nothing to click through when
someone asks how the app is configured.

Only two things are ever coloured: a failed request and a missing key. A state
you must notice is not the place to prove a point about monochrome.

---

## How it works

```
src-tauri/src/
  lib.rs        window setup, protection, hotkey table, tray, commands
  assist.rs     the pipeline: hide → capture → ask → show, plus stage events
  capture.rs    xcap capture (WGC on Windows), downscale, JPEG encode, base64
  envfile.rs    `.env` parsing, lookup order, which key belongs to which provider
  typer.rs      types the answer into the focused window, line by line
  providers.rs  Groq / Gemini / OpenAI / Anthropic requests and error shaping
  settings.rs   resolves .env into what a request uses; remembers hotkeys/question
  panel.rs      panel protection, drag, resize, hide-for-capture, tray helpers
src/
  main.ts       panels, views, answer rendering (text only), no settings form
  tauri.ts      typed command wrappers; browser mode fails honestly
tests/
  ui.test.cjs   95 behaviour checks against the built bundle (jsdom)
```

Details that were deliberate, not incidental:

1. **The panel hides before the capture.** Otherwise the previous answer ends up
   in the next screenshot and inside a third-party API request. It is restored in
   every branch, including errors.
2. **Screenshots are downscaled to a 1568 px long edge and JPEG-encoded at q82.**
   A 4K PNG is ~5 MB per request; this is typically 150–350 KB with no accuracy
   loss for reading text, and the panel shows the exact size uploaded.
3. **The API key never reaches the webview, and is never stored by the app.**
   The UI does not ask for it and cannot display it; the key exists only in
   `.env` and in memory for the duration of a request. `settings.json` no longer
   has a field for it, so there is nothing to redact.
4. **A successful protection call is not treated as proof.** Tauri's
   `set_content_protected` returns `Ok` on Linux (where it is a no-op) and on
   macOS 15+ (where ScreenCaptureKit ignores it), so the green state is gated on
   a per-platform capability check instead. Details in
   [docs/screen-capture-protection.md](docs/screen-capture-protection.md).
5. **The webview has no filesystem, shell or HTTP permission.** Capture and
   network both live in Rust behind named commands, and model output is
   rendered with `textContent`, never HTML.
6. **Protection is per window, and it is re-armed on focus.** Any dialog added
   later needs its own `set_content_protected(true)` or it will show up in
   recordings while the panel does not.
7. **There is no settings screen, by design.** It edited six fields, five of
   which `.env` could silently override — a form that could disagree with the
   running configuration. Removing it removed that class of bug rather than
   documenting it. `settings.json` now holds only the last question and the
   hotkeys, both of which the panel genuinely owns.
8. **Only the template is bundled, never `.env`.** Shipping `contents/.env` as a
   resource would embed the build machine's real key inside the installer.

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

The key is read from `.env` and lives in process memory only for as long as a
request is in flight. It is never written to a log, never rendered in the panel
(the webview has no command that returns it) and never committed —
`.env` is git-ignored. If your `.env` is readable by other users on the machine,
the app says so on stderr with the exact `chmod` to run.

Some recorders (notably NVIDIA Instant Replay / ShadowPlay) react to protected
windows by stopping the recording and showing a notification. On Windows this app
uses `WDA_EXCLUDEFROMCAPTURE`, the quiet option, but test the recorders you
actually use.

---

## Access: codes, not keys

The app no longer needs a provider key on the recipient's machine. There is one
key, on the server, and each person gets an **8-digit code and a password**.

```
you                         server                      their exe
 │                            │                            │
 ├─ issue code 12345678 ─────►│                            │
 │      + password khvqrme7   │                            │
 │                            │◄── sign in (code + pass) ──┤
 │                            ├── session token ──────────►│
 │                            │◄── chat (session token) ───┤
 │                            ├── counts tokens per code   │
 │                            │                            │
 ├─ revoke ──────────────────►│                            │
 │                            │   next request: refused    │
```

The code is the lookup key, the password is what makes it a secret. Neither is
stored in the clear: the password is a PBKDF2 hash, the session is a SHA-256 of
a random token. A database dump hands nobody a working credential.

### What the dashboard does

`https://auwcmcfsdacwallwmgfk.supabase.co/functions/v1/skincare`

Sign in with the administrator code and password. Then, per person:

| Control | Effect |
| --- | --- |
| **Generate** | new 8-digit code + password, shown once |
| **Daily tokens / requests** | how much that code may use each day |
| **Save** | apply the limits immediately |
| **Revoke** | drop every live session *and* refuse new sign-ins |
| **Allow** | restore access |
| **New password** | same code, new password; all sessions dropped |
| **Sign out** | drop sessions only, keep the code usable |
| **Usage** | per-code daily totals, 7/30/90 days |

Revoking is checked on **every request**, not just at launch, so it lands within
one use. The app also keeps the token in `session.json` and clears it the moment
the server says 401/403.

### Where the code lives

`%APPDATA%\com.ghost.panel\session.json` (Windows) holds the session token, and
`gate.json` holds a hash of the code plus this machine's fingerprint. A copied
config directory on a second machine is refused — see `src-tauri/src/gate.rs`.

## Building the exe

### What comes out

| File | Where | What it is |
| --- | --- | --- |
| `Display Helper_0.5.0_x64-setup.exe` | `src-tauri/target/release/bundle/nsis/` | the one you send people |
| `display-helper.exe` | `src-tauri/target/release/` | the same app, no installer |

The installer name comes from `productName` in `src-tauri/tauri.conf.json` plus
the version in `Cargo.toml`. To ship a differently named binary, change
`productName` — but note the name is also on the Start Menu entry and in
Programs & Features, so it should be something you are happy to see there.

```bash
PANEL_API_BASE=https://auwcmcfsdacwallwmgfk.supabase.co/functions/v1/skincare npm run build
```

`PANEL_API_BASE` bakes the endpoint in. Without it the built-in default is used,
which is the same URL, so the app works either way — the variable matters when
you point a build at a different deployment. The old `GHOST_API_BASE` spelling
is still read, with a warning, so an existing build script keeps working.

### Changing the icon

Put your `.ico` at `src-tauri/icons/logo.ico` and run:

```bash
python scripts/set-icon.py
```

That writes every icon Tauri needs — `icon.ico` for the exe, installer,
shortcut, tray and Alt-Tab; the `png` sizes for the window and the bundle; the
Microsoft Store tiles; and `icon.icns` for macOS. Standard-library Python only,
no `npm install`, works offline.

Then `npm run build`. The artwork appears in the tray, on the shortcut, on the
installer and in Programs & Features.

Two things worth knowing:

* **Use a 256x256 frame.** Everything smaller is scaled down from the largest
  frame in the `.ico`, so a 48x48 original stays soft even at 32x32.
* **The frame must be PNG-compressed.** Frames stored as raw DIB bitmaps are
  rejected with a message rather than half-converted; re-export the `.ico`
  with PNG compression (any online converter, or `npx tauri icon`).

`npx tauri icon your-logo.png` is the other route, and it needs a square PNG
rather than an `.ico`. Both end up writing the same files.

### On the file size

A native Windows app that captures the screen, holds HTTPS and types into other
windows cannot be tens of kilobytes. The floor here is set by what is linked in:

| Piece | Roughly | Why it is there |
| --- | --- | --- |
| TLS (`rustls` + `ring`) | 2-3 MB | HTTPS to the backend |
| `tauri` + `wry` + `tao` | 4-6 MB | the window and the webview host |
| `xcap` + Win32 bindings | 1-2 MB | screen capture, incl. WGC |
| `image` codecs | ~1 MB | JPEG/PNG |
| `enigo` | small | typing into other apps |

Realistic output after `strip`/`lto`/`opt-level="s"`: **a single-digit-megabyte
exe**, and the NSIS installer is roughly the same. It will not be 456 KB, and
any build of this feature set that claims to be is either compressing the
binary with a packer (which is the thing that gets flagged by antivirus) or has
left something out.

What is already done to keep it small:

- `opt-level = "s"` — optimise for size, not speed
- `lto = true`, `codegen-units = 1` — cross-crate inlining then dead-code removal
- `strip = "symbols"` — no symbol table at all
- `panic = "abort"` — no unwinding tables
- `image` with only `jpeg` and `png`; `xcap` with only the features it needs
- one webview, no bundled Chromium (WebView2 is a system component)

### What would not help

- **Packing or compressing the exe.** Shrinks the file on disk, expands in
  memory, and gets flagged as suspicious by Windows Defender and every
  enterprise AV. You would trade 2 MB for "this file is dangerous".
- **Stripping the WGC capture path** to save a megabyte. It is the reason
  anti-cheat cannot hook `BitBlt`.
- **Dropping TLS** for a smaller download. There is no HTTP fallback worth
  having.

## On reverse engineering

You cannot make a desktop binary that cannot be reverse engineered. Anyone who
says otherwise is selling a packer. The question is what is left to find, and
this project optimises for it: **there is nothing in the binary worth
extracting**, because the thing that used to be worth extracting is not there.

| Asset | Where it lives | In the shipped exe? |
| --- | --- | --- |
| Provider key | server side, never sent to a client | **No** |
| Session token | `session.json`, issued per install | No — and it is revocable |
| Endpoint | compiled in (`build.rs`) | Yes — a URL is not a secret |
| Screenshots and answers | memory only, never written | **No** |

What *is* done, because it is real:

- **`[profile.release]`** sets `strip = "symbols"`, `lto = true`,
  `codegen-units = 1`, `panic = "abort"`. Function names, debug info and panic
  source paths are gone; typically a third of the size.
- **The endpoint is baked in** by `build.rs` from `GHOST_API_BASE`, so a build
  handed to somebody else already points at the right server and cannot be
  redirected by editing a file next to it. `option_env!` means a build without
  that variable still works.
- **The frontend bundle holds no secret.** It never receives a token it could
  leak; the native side owns the session.
- **Revocation is server-side.** Even a fully disassembled and patched client
  gets no key, because there is no key in it to patch out. Cutting off the
  account cuts off the access.

What is **not** done, and why:

- **Obfuscators and packers.** They rename symbols and wrap the binary, are
  undone by a debugger and an afternoon, and reliably get flagged by antivirus.
  You would trade a small increase in effort for a large increase in suspicion.
- **Anti-debugging tricks** (`IsDebuggerPresent`, `ptrace` checks, VM
  detection). They are a handful of lines to bypass and a permanent source of
  false positives on machines that legitimately run analysis tools.
- **Encrypting strings in the binary.** The decryptor ships in the same file.
  It is a step for an attacker, not a barrier.

The honest statement is this: a determined person can patch the client. What
they cannot patch is the server, and that is where the key, the quota and the
revocation now live. You are not protecting a secret from them — you are keeping
one from ever reaching them.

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
