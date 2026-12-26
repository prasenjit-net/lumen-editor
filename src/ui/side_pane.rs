//! A pane at the side of the window. In a window too narrow to share, it floats
//! over the editor instead of squeezing it.
use super::widgets::{GUTTER, canvas};
use eframe::egui::{self, SidePanel, panel::Side};
use std::ops::RangeInclusive;

pub(super) struct SidePane {
    pub(super) id: &'static str,
    pub(super) side: Side,
    pub(super) default_width: f32,
    pub(super) width_range: RangeInclusive<f32>,
    /// Window width under which the pane floats.
    pub(super) floats_below: f32,
}

impl SidePane {
    pub(super) fn show(self, ctx: &egui::Context, add: impl FnOnce(&mut egui::Ui)) {
        if ctx.content_rect().width() < self.floats_below {
            self.float(ctx, add);
            return;
        }
        SidePanel::new(self.side, self.id)
            .default_width(self.default_width)
            .width_range(self.width_range)
            .resizable(true)
            .show_separator_line(false)
            .frame(canvas(ctx))
            .show(ctx, add);
    }

    /// Floating, the pane keeps the width it was last given beside the editor,
    /// as far as the window allows. Dragging its edge waits for a wider window.
    fn float(&self, ctx: &egui::Context, add: impl FnOnce(&mut egui::Ui)) {
        let gutter = f32::from(GUTTER);
        let area = ctx.available_rect().shrink(gutter / 2.0);
        let docked = egui::containers::panel::PanelState::load(ctx, egui::Id::new(self.id))
            .map_or(self.default_width, |state| state.rect.width());
        let width = docked.min(area.width());
        let left = match self.side {
            Side::Left => area.left(),
            Side::Right => area.right() - width,
        };
        let rect = egui::Rect::from_min_size(
            egui::pos2(left, area.top()),
            egui::vec2(width, area.height()),
        );
        egui::Area::new(egui::Id::new((self.id, "floating")))
            .order(egui::Order::Middle)
            .fixed_pos(rect.min)
            .constrain(false)
            .show(ctx, |ui| {
                ui.painter().add(
                    ctx.style()
                        .visuals
                        .popup_shadow
                        .as_shape(rect, super::theme::PANE_RADIUS),
                );
                let mut pane = ui.new_child(egui::UiBuilder::new().max_rect(rect));
                pane.set_clip_rect(rect.expand(1.0));
                add(&mut pane);
                ui.allocate_rect(rect, egui::Sense::hover());
            });
    }
}

/// Canvas-colored strips at the window's sides, so the outer panes sit a full
/// gutter from the edge like they do from each other.
pub(super) fn window_margins(ctx: &egui::Context) {
    let fill = super::theme::palette(&ctx.style().visuals).canvas;
    for side in [Side::Left, Side::Right] {
        SidePanel::new(side, egui::Id::new(("window_margin", side == Side::Left)))
            .exact_width(f32::from(GUTTER) / 2.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(fill))
            .show(ctx, |_| {});
    }
}

impl super::Workbench<'_> {
    pub(crate) fn window_margins(&mut self, ctx: &egui::Context) {
        window_margins(ctx);
    }
}
