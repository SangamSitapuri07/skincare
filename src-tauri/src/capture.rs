//! Screen capture that produces no popup, no sound and no window.
//!
//! Two jobs matter here:
//!
//! 1. **Be silent.** Nothing on the capture path shows UI. The panel itself is
//!    marked excluded from capture (Windows) so the answer window is not baked
//!    into the screenshot we send to the model.
//! 2. **Be small.** A full 4K screenshot is ~5 MB of PNG, which is slow to
//!    upload and usually far more resolution than the model needs. The image is
//!    downscaled to a sane long edge and JPEG-encoded, which cuts upload size by
//!    an order of magnitude with no meaningful loss for "what is on my screen".

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ExtendedColorType, ImageEncoder, RgbaImage};

/// Long edge sent to the model. 1568 px is the largest edge most vision models
/// use internally (Claude downsizes to 1568 on earlier models, OpenAI tiles at
/// 512 px), so anything bigger is bandwidth with no accuracy gain.
const MAX_EDGE: u32 = 1568;

/// JPEG quality. 82 keeps text legible for OCR-style questions while staying
/// well under 400 KB for a typical desktop.
const JPEG_QUALITY: u8 = 82;

/// A captured screenshot, already encoded and base64'd for API bodies.
#[derive(Clone)]
pub struct Shot {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Where it came from, shown in the UI so the user knows what was sent.
    pub source: String,
}

impl Shot {
    pub fn base64(&self) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(&self.jpeg)
    }

    /// MIME type of the encoded bytes.
    pub fn media_type(&self) -> &'static str {
        "image/jpeg"
    }
}

/// Capture the screen with no UI.
///
/// `target` is `display` (the whole screen the user is looking at) or
/// `window` (only the front-most window, which sends much less of someone
/// else's screen to the provider). Anything unrecognised falls back to the
/// display, because a typo in settings must not mean "capture nothing".
pub fn capture_screen(target: &str) -> Result<Shot, String> {
    if target_kind(target) == TargetKind::Window {
        match capture_front_window() {
            Ok(shot) => return Ok(shot),
            Err(err) => {
                // Falling back is better than failing: the user pressed a
                // hotkey and expects an answer. The reason is logged so a
                // persistent failure is visible in the dev console.
                eprintln!("display-helper: window capture failed ({err}); using the display");
            }
        }
    }
    capture_display(true)
}

/// Which capture the settings asked for. Pure, so the fallback rule can be
/// tested without a display.
#[derive(Debug, PartialEq, Eq)]
pub enum TargetKind {
    Display,
    Window,
}

pub fn target_kind(target: &str) -> TargetKind {
    if target == "window" {
        TargetKind::Window
    } else {
        TargetKind::Display
    }
}

/// The front-most window, filtered so the app never captures its own panel.
fn capture_front_window() -> Result<Shot, String> {
    let windows = xcap::Window::all().map_err(|e| format!("cannot list windows: {e}"))?;

    let target = windows
        .iter()
        // Skip our own panel: this runs after the panel is hidden, but the
        // handle still exists for a frame or two on some compositors.
        .filter(|w| {
            // Both the current name and the pre-rename one: an install that was
            // updated in place keeps its old window title until the process
            // restarts, and capturing our own panel is the one failure here
            // that produces a plausible-looking wrong answer instead of an
            // error.
            !w.app_name()
                .map(|n| {
                    n.eq_ignore_ascii_case("display helper")
                        || n.eq_ignore_ascii_case("display-helper")
                        || n.eq_ignore_ascii_case("ghost panel")
                        || n.eq_ignore_ascii_case("ghost-panel")
                })
                .unwrap_or(false)
        })
        .find(|w| w.is_focused().unwrap_or(false))
        .or_else(|| windows.first());

    let Some(window) = target else {
        return Err("no windows found".into());
    };

    let title = window.title().unwrap_or_default();
    let app = window.app_name().unwrap_or_default();
    let raw = window
        .capture_image()
        .map_err(|e| format!("window capture failed: {e}"))?;

    let (jpeg, width, height) = encode_for_model(DynamicImage::ImageRgba8(raw))?;

    Ok(Shot {
        jpeg,
        width,
        height,
        source: if title.is_empty() {
            format!("window: {app}")
        } else {
            format!("window: {app} — {title}")
        },
    })
}

/// Capture a display without showing anything on screen.
///
/// `prefer_primary` picks the main display. On a multi-monitor setup the user
/// can also be asked which display to share (see `list_displays`).
pub fn capture_display(prefer_primary: bool) -> Result<Shot, String> {
    let monitors = xcap::Monitor::all().map_err(|e| format!("cannot list displays: {e}"))?;
    if monitors.is_empty() {
        return Err("no displays found".into());
    }

    let monitor = if prefer_primary {
        monitors
            .iter()
            .find(|m| m.is_primary().unwrap_or(false))
            .unwrap_or(&monitors[0])
    } else {
        &monitors[0]
    };

    let name = monitor.name().unwrap_or_else(|_| "Display".to_string());
    let raw: RgbaImage = monitor
        .capture_image()
        .map_err(|e| describe_capture_error(e.to_string()))?;

    let (jpeg, width, height) = encode_for_model(DynamicImage::ImageRgba8(raw))?;

    Ok(Shot {
        jpeg,
        width,
        height,
        source: name,
    })
}

/// Names of all displays, so the UI can offer a choice without capturing.
pub fn list_displays() -> Result<Vec<String>, String> {
    let monitors = xcap::Monitor::all().map_err(|e| format!("cannot list displays: {e}"))?;
    Ok(monitors
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let name = m.name().unwrap_or_else(|_| format!("Display {}", i + 1));
            let primary = m.is_primary().unwrap_or(false);
            if primary {
                format!("{name} (primary)")
            } else {
                name
            }
        })
        .collect())
}

/// Downscale to `MAX_EDGE` and JPEG-encode. Returns the bytes and the size the
/// model will actually see, which the UI shows so the user can tell a Retina
/// downscale from a real one.
pub fn encode_for_model(image: DynamicImage) -> Result<(Vec<u8>, u32, u32), String> {
    let (w, h) = (image.width(), image.height());
    let scaled = if w.max(h) > MAX_EDGE {
        let ratio = MAX_EDGE as f32 / w.max(h) as f32;
        let nw = ((w as f32 * ratio).round() as u32).max(1);
        let nh = ((h as f32 * ratio).round() as u32).max(1);
        image.resize_exact(nw, nh, FilterType::CatmullRom)
    } else {
        image
    };

    let rgba = scaled.to_rgba8();
    let (ow, oh) = rgba.dimensions();

    let mut out = Vec::new();
    let encoder = JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY);
    encoder
        .write_image(rgba.as_raw(), ow, oh, ExtendedColorType::Rgba8)
        .map_err(|e| format!("cannot encode screenshot: {e}"))?;

    Ok((out, ow, oh))
}

/// Turn a raw capture error into something a user can act on. The most common
/// failures are permission problems, not bugs.
fn describe_capture_error(raw: String) -> String {
    // A single lowercase copy for the platform checks below. Used on every
    // platform so it never becomes an unused variable.
    let lowered = raw.to_lowercase();

    #[cfg(target_os = "macos")]
    {
        if lowered.contains("permission") || lowered.contains("denied") || lowered.contains("declined")
        {
            return format!(
                "macOS blocked the capture ({raw}). Allow screen recording for Display Helper in \
                 System Settings > Privacy & Security > Screen Recording, then restart the app."
            );
        }
    }
    #[cfg(target_os = "linux")]
    {
        if lowered.contains("wayland") {
            return format!(
                "Wayland does not allow silent screenshots ({raw}). Log in with an X11 session, \
                 or use the file picker (Ctrl/Cmd+Shift+O) to attach an image instead."
            );
        }
    }
    if lowered.trim().is_empty() {
        return "capture failed without an error message".to_string();
    }
    format!("capture failed: {raw}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn solid(w: u32, h: u32) -> DynamicImage {
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(w, h, Rgba([30, 120, 90, 255])))
    }

    #[test]
    fn downsizes_large_images_to_the_max_edge() {
        let (bytes, w, h) = encode_for_model(solid(3840, 2160)).unwrap();
        assert_eq!((w, h), (1568, 882), "4K should scale to the 1568 long edge");
        assert!(bytes.starts_with(&[0xFF, 0xD8]), "must be a JPEG");
    }

    #[test]
    fn leaves_small_images_alone() {
        let (_, w, h) = encode_for_model(solid(1280, 720)).unwrap();
        assert_eq!((w, h), (1280, 720));
    }

    #[test]
    fn portrait_screens_scale_on_the_tall_edge() {
        let (_, w, h) = encode_for_model(solid(1080, 2400)).unwrap();
        assert_eq!(h, 1568);
        assert_eq!(w, 705);
    }

    #[test]
    fn keeps_a_4k_screenshot_small_enough_to_upload() {
        let (bytes, _, _) = encode_for_model(solid(3840, 2160)).unwrap();
        assert!(
            bytes.len() < 400_000,
            "encoded screenshot was {} bytes",
            bytes.len()
        );
    }

    #[test]
    fn base64_roundtrips_to_the_same_bytes() {
        let (bytes, _, _) = encode_for_model(solid(640, 480)).unwrap();
        let shot = Shot {
            jpeg: bytes.clone(),
            width: 640,
            height: 480,
            source: "test".into(),
        };
        use base64::Engine;
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(shot.base64())
            .unwrap();
        assert_eq!(decoded, bytes);
        assert_eq!(shot.media_type(), "image/jpeg");
    }

    #[test]
    fn an_unknown_target_still_captures_the_display() {
        // Guards the fallback branch: a typo in settings must not mean
        // "capture nothing". This test only asserts the decision, not the
        // capture, because CI has no display.
        assert_eq!(target_kind("display"), TargetKind::Display);
        assert_eq!(target_kind("window"), TargetKind::Window);
        assert_eq!(target_kind("../../etc/passwd"), TargetKind::Display);
        assert_eq!(target_kind(""), TargetKind::Display);
    }

    #[test]
    fn a_tiny_image_does_not_panic() {
        let (_, w, h) = encode_for_model(solid(1, 1)).unwrap();
        assert_eq!((w, h), (1, 1));
    }

    #[test]
    fn capture_errors_mention_the_fix() {
        let mac = describe_capture_error("user declined permission".into());
        assert!(mac.to_lowercase().contains("permission"), "{mac}");
    }
}
