//! A permission the agent asks for, at the end of the conversation: what it
//! wants, the exact command, or the changed lines of every file, and the
//! provider's own choices.
use super::{TEXT_SIZE, docked};
use crate::{
    app::command::Command,
    icon,
    model::{
        edit_review::{EditReview, ReviewRow},
        patch_view::PatchLineKind,
    },
    ui::{theme, widgets},
};
use eframe::egui::{self, Align2, FontId, Frame, Margin, RichText, ScrollArea, Sense};
use lumen_agent_core::{ApprovalRequest, SessionId};

const ROW: f32 = 18.0;
/// The review scrolls past this height, so the choices stay in reach.
const REVIEW_HEIGHT: f32 = 260.0;
const TEXT_INSET: f32 = 10.0;

/// Draw `request`; `review` is what its edits would change. While `sent` the
/// answer is on its way and no other can be given.
pub(super) fn approval_card(
    ui: &mut egui::Ui,
    id: SessionId,
    request: &ApprovalRequest,
    review: Option<&EditReview>,
    sent: bool,
    colors: &theme::Palette,
    commands: &mut Vec<Command>,
) -> egui::Response {
    docked::card(ui, colors, |ui| {
        let title = review.map_or_else(|| "Permission needed".into(), EditReview::title);
        header(
            ui,
            &title,
            review.is_some().then_some("Not applied yet"),
            colors,
        );
        // A file tool's summary only repeats the file, which the review names.
        if review.is_none() || !request.summary.starts_with("Use ") {
            let summary = RichText::new(&request.summary).size(TEXT_SIZE);
            ui.add(egui::Label::new(summary.color(colors.text)).selectable(true));
        }
        if let Some(command) = &request.command {
            command_block(ui, command, colors);
        }
        for path in &request.paths {
            if request.edits.iter().any(|edit| edit.path == *path) {
                continue;
            }
            ui.add(
                egui::Label::new(
                    RichText::new(format!("{} {}", icon::FILE, path.display()))
                        .size(theme::META_SIZE)
                        .color(colors.muted),
                )
                .selectable(true),
            );
        }
        if let Some(review) = review {
            ui.push_id(("edit_review", &request.token), |ui| {
                edit_review(ui, review, colors);
            });
        }
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            if sent {
                let text = RichText::new("Sending…").size(theme::META_SIZE);
                ui.label(text.color(colors.muted));
                return;
            }
            for choice in &request.choices {
                let label = RichText::new(&choice.label).size(12.0);
                let button = if choice.allows {
                    egui::Button::new(label.color(colors.on_accent)).fill(colors.accent)
                } else {
                    egui::Button::new(label.color(colors.text))
                };
                if ui
                    .add(button)
                    .on_hover_text(format!("Applies to: {}", choice.scope))
                    .clicked()
                {
                    commands.push(Command::ChatApproval(
                        id,
                        request.token.clone(),
                        choice.id.clone(),
                        None,
                    ));
                }
            }
        });
    })
    .response
}

/// The lamp, what is asked, and at the right where it stands.
fn header(ui: &mut egui::Ui, title: &str, state: Option<&str>, colors: &theme::Palette) {
    ui.horizontal(|ui| {
        let (dot, _) = ui.allocate_exact_size(egui::vec2(13.0, 16.0), Sense::hover());
        widgets::lamp_dot(ui, dot.center());
        ui.label(
            RichText::new(title)
                .font(theme::semibold(ui.ctx(), 13.0))
                .color(colors.text),
        );
        if let Some(state) = state {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let text = RichText::new(state).size(theme::META_SIZE);
                ui.add(egui::Label::new(text.color(colors.muted)).truncate());
            });
        }
    });
}

fn command_block(ui: &mut egui::Ui, command: &str, colors: &theme::Palette) {
    Frame::default()
        .fill(colors.bg)
        .corner_radius(theme::CONTROL_RADIUS)
        .inner_margin(Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let text = RichText::new(format!("$ {command}")).monospace().size(11.5);
            ui.add(egui::Label::new(text.color(colors.text)).selectable(true));
        });
}

/// Every file and its changed lines in one list, so none is out of sight of
/// the scroll bar. Only the rows in view are laid out: a patch can be long.
fn edit_review(ui: &mut egui::Ui, review: &EditReview, colors: &theme::Palette) {
    Frame::default()
        .fill(colors.bg)
        .stroke(egui::Stroke::new(1.0_f32, colors.border))
        .corner_radius(theme::CONTROL_RADIUS)
        .inner_margin(Margin::symmetric(0, 4))
        .show(ui, |ui| {
            let font = FontId::monospace(theme::META_SIZE);
            let advance = ui.fonts_mut(|fonts| fonts.glyph_width(&font, 'm'));
            let view = ui.available_width();
            // Wide characters take more than one cell; leave room for them.
            let content = (review.widest + 4) as f32 * advance + 2.0 * TEXT_INSET;
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.spacing_mut().interact_size.y = 0.0;
            // Inside a row the height at hand is one line, so ask for what it needs.
            let wanted = (review.rows.len() as f32 * ROW).min(REVIEW_HEIGHT);
            ScrollArea::both()
                .max_height(REVIEW_HEIGHT)
                .min_scrolled_height(wanted)
                .auto_shrink([false, true])
                .show_rows(ui, ROW, review.rows.len(), |ui, rows| {
                    ui.set_min_width(content.max(view));
                    for row in &review.rows[rows] {
                        review_row(ui, row, view, &font, colors);
                    }
                });
        });
}

fn review_row(
    ui: &mut egui::Ui,
    row: &ReviewRow,
    view: f32,
    font: &FontId,
    colors: &theme::Palette,
) {
    let size = egui::vec2(ui.available_width(), ROW);
    match row {
        ReviewRow::File {
            path,
            label,
            added,
            removed,
        } => {
            let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
            // Stay in view while the lines below are scrolled sideways.
            let left = ui.clip_rect().left() + TEXT_INSET;
            let mut right = ui.clip_rect().left() + view - TEXT_INSET;
            let middle = rect.center().y;
            let meta = FontId::proportional(theme::META_SIZE);
            for (text, color) in [
                (format!("−{removed}"), colors.error),
                (format!("+{added}"), colors.success),
            ] {
                let at = egui::pos2(right, middle);
                let drawn = ui
                    .painter()
                    .text(at, Align2::RIGHT_CENTER, text, meta.clone(), color);
                right = drawn.left() - 6.0;
            }
            if !label.is_empty() {
                let room = ((right - left) * 0.5).max(0.0);
                let label = widgets::fit_galley(ui, label, meta, colors.muted, room);
                right -= label.size().x;
                let at = egui::pos2(right, middle - label.size().y / 2.0);
                ui.painter().galley(at, label, colors.muted);
                right -= 8.0;
            }
            let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
            let font = theme::medium(ui.ctx(), 12.0);
            let name = widgets::fit_galley(ui, name, font, colors.text, (right - left).max(0.0));
            let at = egui::pos2(left, middle - name.size().y / 2.0);
            ui.painter().galley(at, name, colors.text);
            response.widget_info(|| {
                let text = format!("{path} {label}, {added} added, {removed} removed");
                egui::WidgetInfo::labeled(egui::WidgetType::Label, true, text)
            });
            response.on_hover_text(path);
        }
        ReviewRow::Note(note) => {
            let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
            let left = ui.clip_rect().left() + TEXT_INSET;
            let font = FontId::proportional(theme::META_SIZE);
            let room = (view - 2.0 * TEXT_INSET).max(0.0);
            let text = widgets::fit_galley(ui, note, font, colors.warning, room);
            let at = egui::pos2(left, rect.center().y - text.size().y / 2.0);
            ui.painter().galley(at, text, colors.warning);
            response
                .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, *note));
            response.on_hover_text(*note);
        }
        ReviewRow::Line(line) => {
            let (mark, text, fill) = match line.kind {
                PatchLineKind::Added => ("+ ", colors.diff_added_text, colors.diff_added_bg),
                PatchLineKind::Removed => ("- ", colors.diff_removed_text, colors.diff_removed_bg),
                PatchLineKind::Hunk => ("", colors.info, egui::Color32::TRANSPARENT),
                PatchLineKind::Context => ("  ", colors.muted, egui::Color32::TRANSPARENT),
            };
            let rect = egui::Rect::from_min_size(ui.cursor().min, size);
            ui.painter().rect_filled(rect, 0, fill);
            ui.allocate_ui_with_layout(
                size,
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.add_space(TEXT_INSET);
                    let text = RichText::new(format!("{mark}{}", line.text))
                        .font(font.clone())
                        .color(text);
                    ui.add(egui::Label::new(text).extend().selectable(true));
                },
            );
        }
    }
}
