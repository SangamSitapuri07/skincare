//! The panel, drawn with `egui`.
//!
//! This is a direct port of the webview's panel: same layout, same greys, same
//! two accent colours, same size. What changed is who draws it. There is no
//! HTML, no CSS, no JavaScript and no WebView2 — the window is a GL surface and
//! every widget is drawn by `egui` in this process.
//!
//! ## Why the port was mechanical
//!
//! The webview version already kept all its behaviour in Rust; the frontend was
//! a drawing layer over `invoke()` calls and `panel://` events. So this file is
//! allowed to stay dumb in exactly the same way: it reads a [`Snapshot`], draws
//! it, and calls [`crate::core::Core`] when a button is pressed. No decision is
//! made here that the webview version did not also make in the frontend — and
//! the ones it did make (which view to show, what the header says) are now in
//! `state`, where they can be tested without a window.

use eframe::egui;
use egui::{Color32, FontId, Margin, RichText, Rounding, Stroke, Vec2};

use crate::state::{Snapshot, Stage, View};

// ---------------------------------------------------------------------------
// palette — the same values as the webview's :root block
// ---------------------------------------------------------------------------

/// The panel surface: near-white, a sheet of paper over the desktop.
const BG: Color32 = Color32::from_rgba_premultiplied(252, 252, 253, 240);
/// A shade for pressed and hovered controls.
const BG_SOFT: Color32 = Color32::from_rgba_premultiplied(0, 0, 0, 9);
const BG_STRONG: Color32 = Color32::from_rgba_premultiplied(0, 0, 0, 18);
const LINE: Color32 = Color32::from_rgba_premultiplied(0, 0, 0, 28);
const LINE_STRONG: Color32 = Color32::from_rgba_premultiplied(0, 0, 0, 56);
const TEXT: Color32 = Color32::from_rgb(0x17, 0x19, 0x1b);
const MUTED: Color32 = Color32::from_rgb(0x6b, 0x72, 0x80);
const FAINT: Color32 = Color32::from_rgb(0x9a, 0xa1, 0xa9);
/// The only two colours in the app.
const WARN: Color32 = Color32::from_rgb(0x9a, 0x6b, 0x1f);
const DANGER: Color32 = Color32::from_rgb(0xb4, 0x40, 0x2f);

/// The question box's stable id, so it can be focused from a hotkey.
pub const QUESTION_ID: &str = "display-helper-question";

/// The hotkey card, mirroring the webview's table.
const SHORTCUTS: &[(&str, &str)] = &[
    ("Alt + /", "Show / hide this panel"),
    ("Ctrl + Shift + S", "Capture the screen and ask"),
    ("Alt + 1", "Mode: quick screen read"),
    ("Alt + 2", "Mode: debug the code on screen"),
    ("Alt + 3", "Mode: explain it to me"),
    ("Alt + 4", "Mode: translate what is on screen"),
    ("Ctrl + Shift + D", "Send the staged screenshots"),
    ("Ctrl + Shift + E", "Debug the code on screen"),
    ("Ctrl + Shift + M", "Stage another screenshot"),
    ("Alt + K", "Type the answer — one character per keypress"),
    ("Alt + C", "Pause / resume typing"),
    ("Alt + N", "Hide from taskbar and Alt-Tab"),
    ("Ctrl + Shift + X", "Stop typing"),
    ("Alt + H", "These shortcuts"),
    ("Alt + Z", "Dim mode"),
    ("Ctrl + Shift + Q", "Quit"),
];

/// The mutable text buffers the widgets edit.
///
/// Separate from [`Snapshot`] on purpose: a snapshot is a read-only picture for
/// drawing, and egui's text widgets need somewhere to write. The shell owns one
/// of these, copies the strings into the real state on change, and never
/// loses what the user was typing to a repaint.
#[derive(Debug, Default, Clone)]
pub struct Draft {
    pub question: String,
    pub code: String,
    pub password: String,
}

impl Draft {
    /// Pull the current values out of the state so the first frame shows them.
    pub fn from_inputs(inputs: &crate::state::Inputs) -> Self {
        Self {
            question: inputs.question.clone(),
            code: inputs.code.clone(),
            password: inputs.password.clone(),
        }
    }

    /// Push them back, if they changed.
    pub fn commit(&self, inputs: &mut crate::state::Inputs) {
        if inputs.question != self.question {
            inputs.question = self.question.clone();
        }
        if inputs.code != self.code {
            inputs.code = self.code.clone();
        }
        if inputs.password != self.password {
            inputs.password = self.password.clone();
        }
    }
}

/// What the UI wants the shell to do after a frame.
///
/// Returned rather than performed, because closing and hiding a window is
/// `eframe`'s job and this module owns no window.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Actions {
    /// Hide the window: the toggle key, the close button, or the panic key.
    pub hide: bool,
    /// Ask egui for the question box focus this frame.
    pub focus_question: bool,
    /// The window should be click-through (dim mode while capturing).
    pub dim: bool,
    /// The user asked to quit the process.
    pub quit: bool,
    /// Start a capture, with the question box contents.
    pub capture: bool,
    pub stage: bool,
    pub send: bool,
    pub debug: bool,
    /// `Alt+1..4` chosen a mode.
    pub mode: Option<&'static str>,
    pub arm_typer: bool,
    pub cancel_typer: bool,
    pub copy_answer: bool,
    pub sign_in: bool,
    pub sign_out: bool,
    pub clear_staged: bool,
    /// Ask about an image file instead of the screen.
    pub ask_file: bool,
    pub set_view: Option<View>,
}

/// Draw one frame.
///
/// Pure: it reads the snapshot and returns what the user asked for. Everything
/// that touches the process happens in [`crate::shell`], which is why this can
/// be exercised without a window — see the tests at the bottom.
pub fn draw(
    ctx: &egui::Context,
    snapshot: &Snapshot,
    draft: &mut Draft,
    armed_progress: (usize, usize),
) -> Actions {
    let mut actions = Actions::default();

    // The window is transparent and undecorated, so the panel draws its own
    // background, border and rounded corners — the CSS did this with
    // `backdrop-filter` and `border-radius`, which egui approximates with a
    // rounded rect on a transparent frame.
    let frame = egui::Frame::none()
        .fill(bg_for(snapshot))
        .stroke(Stroke::new(1.0, LINE))
        .rounding(Rounding::same(11))
        .inner_margin(Margin::symmetric(10, 9))
        .outer_margin(Margin::same(0));

    egui::CentralPanel::default()
        .frame(frame)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 7.0);
            match snapshot.view {
                View::Answer => draw_answer(ui, snapshot, draft, armed_progress, &mut actions),
                View::Login => draw_login(ui, snapshot, draft, &mut actions),
                View::Shortcuts => draw_shortcuts(ui, &mut actions),
            }
            draw_toast(ui, snapshot);
        });

    actions
}

/// Dim mode lightens the panel so the desktop shows through.
fn bg_for(snapshot: &Snapshot) -> Color32 {
    if snapshot.dim {
        Color32::from_rgba_premultiplied(252, 252, 253, 150)
    } else {
        BG
    }
}

/// The header strip: status on the left, the three icon buttons on the right.
fn draw_header(ui: &mut egui::Ui, snapshot: &Snapshot, actions: &mut Actions) {
    ui.horizontal(|ui| {
        let text = RichText::new(snapshot.status_line())
            .size(11.0)
            .color(if snapshot.stage == Stage::Error {
                DANGER
            } else {
                MUTED
            });
        ui.label(text);

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_button(ui, "✕", "Hide (Alt+/)").clicked() {
                actions.hide = true;
            }
            if icon_button(ui, "?", "Shortcuts (Alt+H)").clicked() {
                actions.set_view = Some(View::Shortcuts);
            }
            if icon_button(ui, "⏻", "Sign out of this install").clicked() {
                actions.sign_out = true;
            }
        });
    });
}

fn icon_button(ui: &mut egui::Ui, glyph: &str, tooltip: &str) -> egui::Response {
    let response = ui.add(
        egui::Button::new(RichText::new(glyph).size(11.0).color(MUTED))
            .frame(false)
            .min_size(Vec2::new(20.0, 18.0)),
    );
    response.on_hover_text(tooltip)
}

fn draw_answer(
    ui: &mut egui::Ui,
    snapshot: &Snapshot,
    draft: &mut Draft,
    armed_progress: (usize, usize),
    actions: &mut Actions,
) {
    draw_header(ui, snapshot, actions);

    // The question box. A single line, like the webview's input.
    let busy = snapshot.stage.is_busy();
    ui.horizontal(|ui| {
        // A stable id, so `Alt+1..4` and `Ctrl+Shift+T` can focus this box from
        // outside the frame that drew it. An auto id would be derived from the
        // widget order and would move if the layout above it changed.
        let text_edit = egui::TextEdit::singleline(&mut draft.question)
            .id(QUESTION_ID)
            .hint_text("Ask, or leave empty")
            .desired_width(ui.available_width() - 42.0)
            .interactive(!busy);
        let response = ui.add(text_edit);
        // Enter asks, which is what the webview's keydown listener did.
        if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !busy {
            actions.capture = true;
        }
        if ui
            .add_enabled(
                !busy,
                egui::Button::new(RichText::new(if busy { "…" } else { "Go" }).size(11.0))
                    .min_size(Vec2::new(34.0, 22.0)),
            )
            .on_hover_text("Capture the screen and ask")
            .clicked()
        {
            actions.capture = true;
        }
    });

    // The answer pane, which is the thing the panel exists for.
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .max_height((ui.available_height() - 52.0).max(40.0))
        .show(ui, |ui| {
            if snapshot.answer.text.is_empty() && snapshot.answer.error.is_empty() {
                ui.label(
                    RichText::new("Ctrl+Shift+S to capture · Alt+/ to hide")
                        .size(10.0)
                        .color(FAINT),
                );
            } else if !snapshot.answer.error.is_empty() {
                ui.label(RichText::new(&snapshot.answer.error).size(11.5).color(DANGER));
            } else {
                ui.add(
                    egui::Label::new(RichText::new(&snapshot.answer.text).size(11.5).color(TEXT))
                        .wrap(),
                );
            }
        });

    // Staged counter, only when there is something staged.
    if snapshot.staged.0 > 0 {
        ui.horizontal(|ui| {
            let label = if snapshot.staged.0 == 1 {
                "1 screenshot staged".to_string()
            } else {
                format!("{} of {} screenshots staged", snapshot.staged.0, snapshot.staged.1)
            };
            ui.label(RichText::new(label).size(10.0).color(MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ghost_button(ui, "Clear", "Discard staged screenshots").clicked() {
                    actions.clear_staged = true;
                }
            });
        });
    }

    // The action row.
    ui.horizontal(|ui| {
        if ghost_button(ui, "+ Shot", "Capture another screenshot").clicked() {
            actions.stage = true;
        }
        if ghost_button(ui, "Copy", "Copy the answer").clicked() {
            actions.copy_answer = true;
        }
        if ghost_button(ui, "File", "Ask about an image file instead of the screen").clicked() {
            actions.ask_file = true;
        }
        if ghost_button(ui, "Send", "Send the staged screenshots").clicked() {
            actions.send = true;
        }
        if ghost_button(ui, "Debug", "Debug the visible code").clicked() {
            actions.debug = true;
        }

        // Type / Armed, depending on the session.
        if armed_progress.1 > 0 || snapshot.armed {
            let label = format!("Armed {}/{}", armed_progress.0, armed_progress.1);
            if ghost_button(ui, &label, "Stop typing").clicked() {
                actions.cancel_typer = true;
            }
            if ghost_button(ui, "Stop", "Stop typing").clicked() {
                actions.cancel_typer = true;
            }
        } else if ghost_button(ui, "Type", "Type the answer, one character per keypress")
            .clicked()
        {
            actions.arm_typer = true;
        }
    });
}

fn draw_login(ui: &mut egui::Ui, snapshot: &Snapshot, draft: &mut Draft, actions: &mut Actions) {
    draw_header(ui, snapshot, actions);

    ui.label(
        RichText::new("Enter the code and password you were given.")
            .size(10.5)
            .color(MUTED),
    );

    ui.add(
        egui::TextEdit::singleline(&mut draft.code)
            .hint_text("12345678")
            .desired_width(f32::INFINITY)
            .font(FontId::monospace(12.0))
            .interactive(true),
    );
    ui.add(
        egui::TextEdit::singleline(&mut draft.password)
            .hint_text("password")
            .desired_width(f32::INFINITY)
            .password(true),
    );

    if !snapshot.inputs.login_error.is_empty() {
        ui.label(
            RichText::new(&snapshot.inputs.login_error)
                .size(10.5)
                .color(DANGER),
        );
    }
    if !snapshot.inputs.login_quota.is_empty() {
        ui.label(
            RichText::new(&snapshot.inputs.login_quota)
                .size(10.0)
                .color(MUTED),
        );
    }

    if ui
        .add(
            egui::Button::new(RichText::new("Sign in").size(11.0).color(Color32::WHITE))
                .fill(TEXT)
                .rounding(Rounding::same(6))
                .min_size(Vec2::new(ui.available_width(), 24.0)),
        )
        .clicked()
    {
        actions.sign_in = true;
    }
}

fn draw_shortcuts(ui: &mut egui::Ui, actions: &mut Actions) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Shortcuts").size(11.0).color(MUTED));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_button(ui, "✕", "Close").clicked() {
                actions.set_view = Some(View::Answer);
            }
        });
    });

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("shortcuts")
                .num_columns(2)
                .spacing(Vec2::new(10.0, 4.0))
                .show(ui, |ui| {
                    for (keys, what) in SHORTCUTS {
                        ui.label(
                            RichText::new(*keys)
                                .size(10.0)
                                .monospace()
                                .color(TEXT),
                        );
                        ui.label(RichText::new(*what).size(10.0).color(MUTED));
                        ui.end_row();
                    }
                });
        });
}

fn draw_toast(ui: &mut egui::Ui, snapshot: &Snapshot) {
    if !snapshot.toast_visible() {
        return;
    }
    let colour = if snapshot.toast.is_error { DANGER } else { WARN };
    ui.label(RichText::new(&snapshot.toast.message).size(10.5).color(colour));
}

/// A frameless text button, matching the webview's `.ghost`.
fn ghost_button(ui: &mut egui::Ui, label: &str, tooltip: &str) -> egui::Response {
    let response = ui.add(
        egui::Button::new(RichText::new(label).size(10.0).color(MUTED))
            .frame(false)
            .min_size(Vec2::new(0.0, 18.0)),
    );
    response.on_hover_text(tooltip)
}

/// Install the fonts, spacing and colours once at startup.
pub fn configure(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::light();
    visuals.panel_fill = Color32::TRANSPARENT;
    visuals.window_fill = Color32::TRANSPARENT;
    visuals.override_text_color = Some(TEXT);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    visuals.widgets.inactive.bg_fill = BG_SOFT;
    visuals.widgets.hovered.bg_fill = BG_STRONG;
    visuals.widgets.active.bg_fill = BG_STRONG;
    visuals.selection.bg_fill = BG_STRONG;
    visuals.selection.stroke = Stroke::new(1.0, LINE_STRONG);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.button_padding = Vec2::new(6.0, 2.0);
    style.spacing.item_spacing = Vec2::new(6.0, 6.0);
    style.text_styles.insert(
        egui::TextStyle::Body,
        FontId::new(11.5, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        FontId::new(10.0, egui::FontFamily::Proportional),
    );
    ctx.set_style(style);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> egui::Context {
        let ctx = egui::Context::default();
        configure(&ctx);
        ctx
    }

    /// The smoke test: one frame of each view must draw without panicking.
    ///
    /// egui will happily panic on a bad layout or an id clash, and neither
    /// shows up until a frame is actually run — which on a real machine is a
    /// crash in front of the user. Running the frame headlessly catches it.
    #[test]
    fn every_view_draws_a_frame() {
        for view in [View::Answer, View::Login, View::Shortcuts] {
            let ctx = ctx();
            let mut snapshot = Snapshot::default();
            snapshot.view = view;
            // Two passes: egui lays out on the first, so a size-dependent
            // panic only appears on the second.
            let mut draft = Draft::default();
            for _ in 0..2 {
                let _ = ctx.run(Default::default(), |ctx| {
                    let _ = draw(ctx, &snapshot, &mut draft, (0, 0));
                });
            }
        }
    }

    /// The error pane must have its own branch: an error with an empty answer
    /// is the common failure, and drawing the placeholder over it would hide
    /// the reason the request failed.
    #[test]
    fn an_error_draws_without_an_answer_text() {
        let ctx = ctx();
        let mut snapshot = Snapshot::default();
        snapshot.stage = Stage::Error;
        snapshot.answer.error = "could not reach the server".into();
        let mut draft = Draft::default();
        for _ in 0..2 {
            let _ = ctx.run(Default::default(), |ctx| {
                let _ = draw(ctx, &snapshot, &mut draft, (0, 0));
            });
        }
    }

    /// The armed counter only shows up when a session is running, so this
    /// exercises the other branch of the action row.
    #[test]
    fn the_armed_row_draws() {
        let ctx = ctx();
        let mut snapshot = Snapshot::default();
        snapshot.armed = true;
        snapshot.typed = (3, 42);
        let mut draft = Draft::default();
        for _ in 0..2 {
            let _ = ctx.run(Default::default(), |ctx| {
                let _ = draw(ctx, &snapshot, &mut draft, (3, 42));
            });
        }
    }

    /// Dim mode changes the fill, and the value has to stay in range: a fully
    /// transparent panel would be an invisible window with no way to find it.
    #[test]
    fn dim_mode_keeps_the_panel_visible() {
        let mut snapshot = Snapshot::default();
        snapshot.dim = true;
        let alpha = bg_for(&snapshot).a();
        assert!(alpha > 100, "dim must still be findable, got alpha {alpha}");
        snapshot.dim = false;
        assert!(bg_for(&snapshot).a() > alpha, "normal mode is more opaque");
    }

    #[test]
    fn a_fresh_draw_asks_for_nothing() {
        let ctx = ctx();
        let snapshot = Snapshot::default();
        let mut actions = Actions::default();
        let mut draft = Draft::default();
        for _ in 0..2 {
            let _ = ctx.run(Default::default(), |ctx| {
                actions = draw(ctx, &snapshot, &mut draft, (0, 0));
            });
        }
        assert_eq!(actions, Actions::default(), "no click, no action");
    }

    /// The palette is the contract with the old look: two accent colours, both
    /// for problems. A third would mean the port drifted.
    #[test]
    fn only_two_colours_are_used_for_state() {
        assert_ne!(WARN, DANGER);
        assert_ne!(WARN, MUTED);
        assert_ne!(DANGER, MUTED);
    }
}
