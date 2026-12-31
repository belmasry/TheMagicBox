pub mod admin;
pub mod library;

use egui::{Color32, CornerRadius, Margin, RichText, Stroke, Ui, Visuals};

use crate::models::SessionStatus;

pub const BG_CARD: Color32 = Color32::from_rgb(24, 30, 42);
pub const BG_PANEL: Color32 = Color32::from_rgb(15, 20, 30);
pub const ACCENT_PRIMARY: Color32 = Color32::from_rgb(99, 102, 241); // Indigo
pub const ACCENT_OK: Color32 = Color32::from_rgb(34, 197, 94); // Green
pub const ACCENT_WARN: Color32 = Color32::from_rgb(245, 158, 11); // Amber
pub const ACCENT_LOCKED: Color32 = Color32::from_rgb(239, 68, 68); // Red
pub const TEXT_MUTED: Color32 = Color32::from_rgb(148, 163, 184);

/// Applies a crisp dark-slate theme with generous spacing and readable typography.
pub fn apply_theme(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.panel_fill = BG_PANEL;
    visuals.window_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(44, 54, 72));
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(36, 44, 60);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(51, 63, 84);
    visuals.widgets.active.bg_fill = ACCENT_PRIMARY;
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(99, 102, 241, 110);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.global_style()).clone();
    style.spacing.item_spacing = egui::vec2(10.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.window_margin = Margin::same(16);
    if let Some(body) = style.text_styles.get_mut(&egui::TextStyle::Body) {
        body.size = 14.0;
    }
    if let Some(button) = style.text_styles.get_mut(&egui::TextStyle::Button) {
        button.size = 13.5;
    }
    ctx.set_global_style(style);
}

/// Renders a rounded status badge (`Unlocked`, `Completed`, or `Locked`).
pub fn status_badge(ui: &mut Ui, status: SessionStatus) {
    let (label, color) = match status {
        SessionStatus::Unlocked => ("UNLOCKED", ACCENT_PRIMARY),
        SessionStatus::Completed => ("COMPLETED", ACCENT_OK),
        SessionStatus::Locked => ("LOCKED", ACCENT_LOCKED),
    };
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(
            color.r(),
            color.g(),
            color.b(),
            40,
        ))
        .stroke(Stroke::new(1.0, color))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(11.0).strong().color(color));
        });
}

/// Reads plain text directly from the OS clipboard (Windows-reliable via `arboard`).
pub fn read_clipboard_text() -> Result<String, String> {
    let mut clipboard = arboard::Clipboard::new()
        .map_err(|e| format!("Clipboard unavailable: {e}"))?;
    clipboard
        .get_text()
        .map_err(|e| format!("Could not read clipboard text: {e}"))
}

/// Styled card container used across Library, Player, Analytics, and Admin views.
pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0, Color32::from_rgb(43, 52, 68)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
}
