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
| **Groq by default** | `GROQ_API_KEY` in a `.env` file is all it needs. Gemini, OpenAI and Anthropic are one line away. The key never reaches the webview. |
| **Answer in place** | Streaming stage updates ("capturing", "thinking"), the answer, the model and latency, a Copy button, and exactly how many KB were uploaded. |
| **Runs in the background** | Nothing on screen at launch. `Alt+/` raises the panel, `Alt+/` dismisses it, the tray icon always brings it back. |

### Provider support

| Provider | `.env` variable | Endpoint | Default model |
| --- | --- | --- | --- |
| **Groq** (default) | `GROQ_API_KEY` | `POST /openai/v1/chat/completions` with `image_url` | `qwen/qwen3.8-27b` |
| Google Gemini | `GEMINI_API_KEY` | `POST /v1beta/models/{model}:generateContent` with `inline_data` | `gemini-3.5-flash-lite` |
| OpenAI | `OPENAI_API_KEY` | `POST /v1/responses` with `input_image` | `gpt-4.1-mini` |
| Anthropic | `ANTHROPIC_API_KEY` | `POST /v1/messages` with a base64 image block | `claude-sonnet-5-5` |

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

## API keys: put them in `.env`

There is one place a key can go: a `.env` file. Copy the template, paste your
key, done:

```bash
cp .env.example .env
# then edit .env:
#   GROQ_API_KEY=gsk_your_key_here
```

`GHOST_PROVIDER` picks the provider (`groq` by default); switching to Gemini is
`GHOST_PROVIDER=gemini` plus a `GEMINI_API_KEY`. Nothing else changes.

Where the app looks, first hit wins:

| Path | When |
| --- | --- |
| `<install dir>/contents/.env` | Bundled layout (what the installer produces) |
| `<dir of the executable>/.env` | Portable / unpacked builds |
| `./.env` | `npm run dev` from the repo root |
| `<app config dir>/.env` | Always works, regardless of working directory |

On Windows the config dir is `%APPDATA%\app.ghostpanel.desktop`; on Linux
`~/.config/app.ghostpanel.desktop`; on macOS
`~/Library/Application Support/app.ghostpanel.desktop`. The file is re-read on
every request, so editing it is enough to pick up a new key — no restart, and no
"reload" button to forget to press.

`.env` is git-ignored; `.env.example` is the tracked template and holds
placeholders only. The key value never crosses into the webview, and there is no
settings dialog to paste one into: `.env` is the only place a key can come from.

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
npm run check   # typecheck + build + 112 behaviour checks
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

`Ctrl+Shift+Y` arms the typer: **nothing is typed yet**. Focus the window you
want the text in, then press `Ctrl+Shift+Y` again and it types. `Ctrl+Shift+X`
or the tray menu cancels, including mid-run. The panel draws a border while
armed so the state is obvious.

Why two presses and not "press any key": catching an arbitrary keypress
system-wide needs a `WH_KEYBOARD_LL` hook, which is the exact mechanism
anti-cheat and keylogger detection look for. Installing one would undo the point
of the rest of this app. The hotkey is registered with `RegisterHotKey`, which
does not hook anything — and it still gives the guarantee that matters: nothing
is typed until you deliberately ask for it.

Three limits worth knowing:

| Limit | Why |
| --- | --- |
| It types, it does not paste | Synthetic keystrokes go to whatever window has focus. Anything that filters injected input will ignore it; there is no API that pastes into arbitrary apps. |
| Newlines are sent as real `Return` presses | enigo's `text()` stops at the first `\n` and drops the rest, so the answer is sent line by line. The final line has no trailing `Return`, so the app never submits on your behalf. |
| Control characters are stripped | A stray `ESC` from a model answer must not reach a terminal. `\n` and `\t` are the only control characters kept. |

The ceiling is 20,000 characters — long enough for any real answer, small enough
that a misfire into the wrong window cannot paste a novel into a chat box.

### One character per press

`GHOST_TYPE_MODE` in `.env` decides how much one press emits:

```bash
GHOST_TYPE_MODE=whole   # default: one press types the entire answer
GHOST_TYPE_MODE=char    # one press types exactly one character
```

In `char` mode you arm once with `Ctrl+Shift+Y`, then every press emits the next
character. The panel shows `Typing 12/340` as you go, `Stop` stays available the
whole time, and the last character disarms automatically — you never press a key
that emits nothing.

This is a pacing control, not a concealment one, and the distinction is worth
being precise about. Both modes type through the same hotkey-triggered
`SendInput` call, so a keystroke log shows `Ctrl+Shift+Y` repeated either way.
What `char` buys you is control over speed and a cheaper misfire: one character
into the wrong window instead of hundreds. It does not, and is not intended to,
make the output indistinguishable from handwriting.

### Leaving auto-typer mode

Auto-typing is a mode, and it is linked to the panel rather than floating free:

| Action | Effect |
| --- | --- |
| `Ctrl/Cmd + Shift + X` | Cancel, armed or mid-run |
| **Stop** button | Same thing, visible only while armed |
| **Tray → Cancel typing** | Works while the panel is hidden |
| `Alt + /` (dismiss the panel) | Disarms the typer and says so |

That last row is the important one. The panel is the only place that shows
"armed", so leaving it armed while the panel is hidden would create an invisible
state where some later keypress types a stale answer into whatever happens to
have focus. Dismissing therefore cancels — the coupling is deliberately in the
safe direction, not the convenient one.

What it will never type is anything except the model's answer. The text comes
from `LastAnswer`, which is written in exactly two places (the single-shot and
the multi-shot completion), so panel labels, error messages and hotkey notices
cannot reach the typer.

### A note on `Alt` hotkeys

`RegisterHotKey` does not swallow the keystroke. When you press `Alt+/`, the
focused app **also** receives `Alt+/` — usually harmless, but if an app you use
has an `Alt+/` binding, you will trigger both. `Ctrl+Shift` combinations have the
same property. This is a Windows constraint on registered hotkeys, not something
this app can suppress without installing a low-level keyboard hook — which is
exactly the mechanism anti-cheat flags, so it is not an option here.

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
  typer.rs      types the answer into the focused window, whole or char-by-char
  providers.rs  Groq / Gemini / OpenAI / Anthropic requests and error shaping
  settings.rs   resolves .env into what a request uses; remembers hotkeys/question
  panel.rs      panel protection, drag, resize, hide-for-capture, tray helpers
src/
  main.ts       panels, views, answer rendering (text only), no settings form
  tauri.ts      typed command wrappers; browser mode fails honestly
tests/
  ui.test.cjs   112 behaviour checks against the built bundle (jsdom)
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

## On reverse engineering

You cannot make a desktop binary that cannot be reverse engineered. The question
is what is left to find, and this project optimises for the thing that actually
matters: **there is nothing in the binary worth extracting.**

| Asset | Where it lives | In the shipped exe? |
| --- | --- | --- |
| API key | `.env` at runtime, held in memory per request | **No** |
| Provider key names, prompts, endpoints | strings in the code | Yes — and they are not secrets |
| Screenshots and answers | memory only, never written | **No** |

The key is the only valuable thing, and it is deliberately not compiled in. If
someone disassembles `GhostPanel.exe` they learn that it calls Groq's API and
which prompt it uses — information the README already tells them.

What *is* done, because it is free and real:

- `[profile.release]` sets `strip = "symbols"`, `lto = true` and
  `panic = "abort"`. This removes function names, debug info and panic source
  paths from the binary — typically a third of the size. It raises the cost of
  casual inspection.
- No secrets in the frontend bundle either. The bundle is 9.8 kB and contains no
  key, no API host and no setting it could leak; the webview never receives one.

What is **not** done, and why:

- **Obfuscation is not obfuscation on a compiled binary.** Tools that promise to
  "protect" a Rust exe mostly rename symbols and add a packer. Any of them can
  be undone by someone with a debugger and an afternoon, and packers are a
  reliable way to get flagged by antivirus — you would trade a small increase in
  effort for a large increase in suspicion.
- **If you ever need real protection, it is server-side.** Run the API key behind
  your own endpoint and ship the app with no key at all. That is the only design
  where extracting the binary gains an attacker nothing, and it is why this
  section is short: the architecture already made the question mostly moot.

### If you were planning to bake the key in at build time

Don't — and it is worth being precise about why, because the instinct ("compile
it in so it can't be read") produces the opposite of the intended result.

| Approach | What an attacker needs | Verdict at build time |
| --- | --- | --- |
| `.env` beside the exe (today) | the file, which is not in the exe | **safest** — exe is harmless to share |
| `env!` / `option_env!` / `include_str!` / `build.rs` | `strings GhostPanel.exe \| findstr gsk_` | seconds; strip does not touch it |
| XOR / base64 / "encrypted" literal | the same, plus reading the 20-line decoder | an hour |
| Your own proxy server | an account on your proxy | **the only real option** |

The first row is the important one. `strip = "symbols"` removes *symbol names*,
not *data* — a key compiled in with `include_str!` lands in `.rdata` as a plain
literal and `strings` finds it in about as long as it takes to type the command.
XOR'ing it first doesn't help: the decryptor is in the same binary, so the
"decryption" is a step for the attacker, not a barrier. There is no version of
this that survives contact with a debugger.

Compare the two failure modes. With the key compiled in, **you cannot share the
exe with anyone** — one friend, one download link, one USB stick, and your key is
burnt and possibly rate-limited or billed. With `.env`, the exe is harmless and
whoever runs it supplies their own key. Baking it in doesn't protect the key from
the attacker; it hands the attacker a reason to go looking.

The honest ranking for a real release is: BYOK (what it does now) → proxy →
baked-in. If you later want to distribute this to people who will not go get
their own key, build the proxy: the app then talks to your endpoint, and what is
in the binary is an endpoint URL plus, at worst, a token you can rotate, rate
limit and revoke per user. That is a key you can *defend*; a baked-in secret is
one you can only *hope* nobody runs `strings` on.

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
