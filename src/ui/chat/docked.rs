//! What the cards that wait for you share: the frame with its lamp edge, and a
//! body that scrolls past a height limit.
use crate::ui::theme;
use eframe::egui::{self, Frame, Margin, ScrollArea};

/// A card that waits for you, which its lamp-colored edge says.
pub(super) fn card<R>(
    ui: &mut egui::Ui,
    colors: &theme::Palette,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    Frame::default()
        .fill(colors.raise)
        .stroke(egui::Stroke::new(1.0_f32, colors.lamp_line))
        .corner_radius(theme::PANE_RADIUS)
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            add(ui)
        })
}

/// Content that scrolls once it is taller than `limit`. A docked card sits in
/// a panel that sizes itself from its content, where a scroll area would never
/// grow past the panel's last height; so this asks for the height its content
/// had in the frame before.
pub(super) fn scrolling(
    ui: &mut egui::Ui,
    id: egui::Id,
    limit: f32,
    add: impl FnOnce(&mut egui::Ui),
) {
    let wanted = ui
        .data(|data| data.get_temp::<f32>(id))
        .unwrap_or(limit)
        .min(limit);
    let output = ScrollArea::vertical()
        .id_salt(id)
        .max_height(limit)
        .min_scrolled_height(wanted)
        .auto_shrink([false, true])
        .show(ui, add);
    let content = output.content_size.y;
    if (content.min(limit) - wanted).abs() > 0.5 {
        ui.data_mut(|data| data.insert_temp(id, content));
        ui.ctx().request_repaint();
    }
}
