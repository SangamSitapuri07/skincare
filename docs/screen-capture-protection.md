# Hiding a window from screen recorders

Research notes behind Ghost Panel's "invisible panel" feature. Short version:
there is exactly one supported API that does this, it works on Windows, and
Apple removed its effect on macOS 15.

Ghost Panel uses it in two separate ways, and it helps to keep them apart:

- **The hotkey capture is silent by construction.** It renders no UI, so there
  is nothing for a recorder to catch. This works on every platform.
- **The answer panel is a real window on screen.** Making *that* invisible is
  what the API below does, and where it fails the app says so.

## The APIs

### Windows — `SetWindowDisplayAffinity`

```c
BOOL SetWindowDisplayAffinity(HWND hWnd, DWORD dwAffinity);
```

| Value | What a capture sees |
| --- | --- |
| `WDA_NONE` `0x00` | The window, normally. |
| `WDA_MONITOR` `0x01` | A black rectangle where the window is. Works back to Windows 7. |
| `WDA_EXCLUDEFROMCAPTURE` `0x11` | Nothing at all — the desktop behind the window shows through. Windows 10 2004 (build 19041)+ only. |

`WDA_EXCLUDEFROMCAPTURE` is enforced by DWM: the window is composited to the
physical display but not into the frame handed to capture clients. It is
respected by desktop duplication (OBS Display Capture, most screenshot tools),
Windows.Graphics.Capture (Windows 10 1903+ / OBS 26+ Window Capture), and the
share paths used by Zoom, Teams, Meet and Discord.

Limits that matter in practice:

- **Top-level windows only.** Child windows inherit; you cannot protect a single
  control. Every dialog/popup is a separate HWND that starts unprotected.
- **DWM must be composing.** Remote Desktop sessions can disable it.
- **Not DRM.** Microsoft says so explicitly. `PrintWindow` can read a protected
  window directly; a phone camera sees the screen.
- **Some recorders notice.** NVIDIA ShadowPlay / Instant Replay stops recording
  and notifies when a protected window appears. `WDA_EXCLUDEFROMCAPTURE` is far
  less conspicuous than `WDA_MONITOR`.

Framework support:

| Framework | Call |
| --- | --- |
| Electron | `win.setContentProtection(true)` → `WDA_EXCLUDEFROMCAPTURE` |
| Tauri 2 | `window.set_content_protected(true)` → same; config key `contentProtected` |
| Win32 | `SetWindowDisplayAffinity(hwnd, 0x11)` |

This app uses the Win32 row directly, from `app/src/platform.rs`. That is what
naming the call buys: nothing between the preference and the API to return a
success that means nothing.

### macOS — `NSWindow.sharingType`

```swift
window.sharingType = .none   // NSWindowSharingNone
```

- macOS ≤ 14: excluded from legacy `CGWindowListCreateImage` capture, and in
  practice from ScreenCaptureKit on 12.3–14.
- macOS 15 (Sequoia) and later: **ignored by ScreenCaptureKit**, which is what
  QuickTime, current Zoom, Teams, Meet-on-Chrome and OBS use. The call still
  returns success. Apple's documented position is that no public API prevents
  screen capture. Chromium works around it with an undocumented API that will
  not pass App Store review.
- `screencapture`, Cmd+Shift+3/4/5 and some older apps still use legacy paths,
  so behaviour is inconsistent rather than uniformly broken.

### Linux

No compositor-level exclusion on X11 or Wayland. Third-party compositors could
in theory implement one, but no mainstream one does. The only portable answer is
"do not show the window while recording".

## The approaches people try first

| Approach | Why it fails |
| --- | --- |
| Detect the recorder, then hide | No supported API to ask "is a capture running?" on Windows/macOS. Process-name sniffing is brittle, race-prone, and breaks on every recorder update. |
| `SetLayeredWindowAttributes` with alpha 0 | Makes the window invisible to *you* too, or requires flickering it during capture. |
| An always-on-top "shield" window | Shows up in the capture itself. |
| A browser page | Absolutely not — the tab is inside the window being recorded; nothing a page does can escape that. |
| PiP / separate display | Works, but is not "invisible". |

## Why "the API returned success" is not enough

Verified in the framework sources, not assumed:

- `tao` (the windowing layer under Tauri, which the earlier build used)
  implements `set_content_protection` on Windows as
  `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` and on macOS as
  `NSWindow.setSharingType(.none)` — the same two calls this build makes itself.
- On **Linux** the same method is compiled to a no-op — the parameter is
  `#[allow(unused)]` and no platform call is made. It still returns `Ok`.
- On **macOS 15+** the sharing type *is* set, but ScreenCaptureKit ignores it,
  so the call succeeds while recorders still see the window.

So a boolean "did the call succeed" is misleading on two of three platforms.
Ghost Panel therefore separates **requested state** (what we asked for) from
**effective state** (whether the platform can honour it), which is why the
toggle renders off with an explanation on Linux and on macOS 15+.

## What Ghost Panel does about the gaps

1. Platform-appropriate API call, with the black-box fallback documented rather
   than hidden.
2. **Panic-hide on a global hotkey** — the one method that works everywhere,
   because a window that is not on screen is not in any frame.
3. A per-platform capability check that keeps the green state honest, so nobody
   trusts a "success" the OS silently ignores.

## Silent capture vs invisible panel

A screenshot taken with `xcap` (or any native API) does not involve a
screenshot tool, so nothing appears on screen and nothing is announced. That is
true everywhere. On macOS the *permission* prompt for Screen Recording appears
exactly once, on first use, and cannot be suppressed — after that, captures are
silent. On Wayland, silent capture is not permitted by design and the app offers
a file picker instead.

## Testing your setup

1. Open the panel, confirm the status line reads protected.
2. Record with the recorder you actually use, at the quality you actually use.
3. Watch the recording: the panel should be missing (Windows) or missing-with-a
   caveat (macOS ≤14) — not a black box, and not present.
4. Test the panic hotkey while recording; it must vanish from the recording too.
5. Repeat after OS and recorder updates. This behaviour is not contractual.
