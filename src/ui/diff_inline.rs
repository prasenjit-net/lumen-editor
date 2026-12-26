//! A comparison as one read-only list: removed lines above the added ones.
use super::{source_control::highlighted_line, theme};
use crate::{
    model::inline_diff::{InlineRow, inline_rows},
    services::source_control::GitComparison,
};
use eframe::egui::{self, Color32, FontId, ScrollArea};
use std::{ops::Range, sync::Arc};

pub(super) const SIDE_BY_SIDE: &str = "Side by side";
pub(super) const INLINE: &str = "Inline";

type Syntax<'a> = &'a [(Range<usize>, Color32)];

/// Rows and line starts, kept while the comparison is the same one.
struct Prepared {
    rows: Vec<InlineRow>,
    old_starts: Vec<usize>,
    new_starts: Vec<usize>,
    longest: usize,
}

/// The choice between the two ways to look at a comparison.
pub(super) fn view_choice(ui: &mut egui::Ui, inline: &mut bool) {
    let current = if *inline { INLINE } else { SIDE_BY_SIDE };
    if let Some(picked) = super::widgets::segmented(ui, &[SIDE_BY_SIDE, INLINE], current) {
        *inline = picked == INLINE;
    }
}

fn line_starts(text: &str) -> (Vec<usize>, usize) {
    let mut starts = Vec::new();
    let mut longest = 0;
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        starts.push(start);
        start += line.len();
        longest = longest.max(line.len());
    }
    (starts, longest)
}

fn prepare(ui: &egui::Ui, id: egui::Id, comparison: &Arc<GitComparison>) -> Arc<Prepared> {
    type Kept = (Arc<GitComparison>, Arc<Prepared>);
    if let Some((known, prepared)) = ui.data(|data| data.get_temp::<Kept>(id))
        && Arc::ptr_eq(&known, comparison)
    {
        return prepared;
    }
    let (old_starts, old_longest) = line_starts(&comparison.base);
    let (new_starts, new_longest) = line_starts(comparison.changed.as_deref().unwrap_or_default());
    let prepared = Arc::new(Prepared {
        rows: inline_rows(
            old_starts.len(),
            new_starts.len(),
            &comparison.old_lines,
            &comparison.new_lines,
        ),
        old_starts,
        new_starts,
        longest: old_longest.max(new_longest).min(2_000),
    });
    ui.data_mut(|data| data.insert_temp(id, (comparison.clone(), prepared.clone())));
    prepared
}

fn line_at<'a>(text: &'a str, starts: &[usize], number: usize) -> (&'a str, usize) {
    let start = starts.get(number - 1).copied().unwrap_or(text.len());
    let end = starts.get(number).copied().unwrap_or(text.len());
    (text[start..end].trim_end_matches(['\n', '\r']), start)
}

pub(super) struct InlineDiff<'a> {
    pub(super) id: &'a str,
    pub(super) comparison: &'a Arc<GitComparison>,
    pub(super) base_syntax: Syntax<'a>,
    pub(super) changed_syntax: Syntax<'a>,
    pub(super) font: &'a FontId,
    pub(super) line_height: f32,
}

impl InlineDiff<'_> {
    pub(super) fn show(self, ui: &mut egui::Ui) {
        let colors = theme::palette(ui.visuals());
        let id = ui.id().with(self.id);
        let prepared = prepare(ui, id, self.comparison);
        let changed = self.comparison.changed.as_deref().unwrap_or_default();
        let digit = ui.fonts_mut(|fonts| fonts.glyph_width(self.font, '0'));
        let digits = prepared
            .old_starts
            .len()
            .max(prepared.new_starts.len())
            .max(100)
            .ilog10() as f32
            + 1.0;
        let column = digits * digit + 10.0;
        let text_left = 2.0 * column + 2.0 * digit + 6.0;
        let width = text_left + prepared.longest as f32 * digit + 20.0;
        let height = self.line_height.max(16.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::both()
            .id_salt(self.id)
            .auto_shrink(false)
            .show_rows(ui, height, prepared.rows.len(), |ui, range| {
                let width = width.max(ui.available_width());
                ui.set_min_width(width);
                for row in &prepared.rows[range] {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
                    let (numbers, mark, fill, ink) = match *row {
                        InlineRow::Same { old, new } => {
                            ((Some(old), Some(new)), "", None, colors.muted)
                        }
                        InlineRow::Removed(old) => (
                            (Some(old), None),
                            "−",
                            Some(colors.diff_removed_bg),
                            colors.diff_removed_text,
                        ),
                        InlineRow::Added(new) => (
                            (None, Some(new)),
                            "+",
                            Some(colors.diff_added_bg),
                            colors.diff_added_text,
                        ),
                        InlineRow::Gap(count) => {
                            let noun = if count == 1 { "line" } else { "lines" };
                            ui.painter().rect_filled(rect, 0, colors.input);
                            ui.painter().text(
                                egui::pos2(rect.left() + text_left, rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                format!("{count} unchanged {noun}"),
                                FontId::proportional(theme::META_SIZE),
                                colors.muted,
                            );
                            continue;
                        }
                    };
                    if let Some(fill) = fill {
                        ui.painter().rect_filled(rect, 0, fill);
                    }
                    for (index, number) in [numbers.0, numbers.1].into_iter().enumerate() {
                        if let Some(number) = number {
                            ui.painter().text(
                                egui::pos2(
                                    rect.left() + column * (index as f32 + 1.0),
                                    rect.center().y,
                                ),
                                egui::Align2::RIGHT_CENTER,
                                number,
                                self.font.clone(),
                                colors.muted,
                            );
                        }
                    }
                    ui.painter().text(
                        egui::pos2(rect.left() + 2.0 * column + digit, rect.center().y),
                        egui::Align2::CENTER_CENTER,
                        mark,
                        self.font.clone(),
                        ink,
                    );
                    let ((line, start), syntax) = match *row {
                        InlineRow::Removed(old) => (
                            line_at(&self.comparison.base, &prepared.old_starts, old),
                            self.base_syntax,
                        ),
                        InlineRow::Added(new) | InlineRow::Same { new, .. } => (
                            line_at(changed, &prepared.new_starts, new),
                            self.changed_syntax,
                        ),
                        InlineRow::Gap(_) => continue,
                    };
                    let job = highlighted_line(line, start, syntax, self.font, colors.text);
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(rect.with_min_x(rect.left() + text_left))
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        |ui| {
                            ui.add(egui::Label::new(job).extend());
                        },
                    );
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_versions_are_listed_with_their_numbers_and_far_lines_folded() {
        let ctx = egui::Context::default();
        theme::configure_ui(&ctx);
        let mut old: Vec<String> = (1..=30).map(|n| format!("line {n}")).collect();
        let base = old.join("\n");
        old[14] = "new text".into();
        let comparison = Arc::new(GitComparison {
            base,
            changed: Some(old.join("\r\n")),
            old_lines: [15].into(),
            new_lines: [15].into(),
            hunks: Vec::new(),
        });
        let font = FontId::monospace(13.0);
        let mut texts = Vec::new();
        for _ in 0..2 {
            let output = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    InlineDiff {
                        id: "test",
                        comparison: &comparison,
                        base_syntax: &[],
                        changed_syntax: &[],
                        font: &font,
                        line_height: 20.0,
                    }
                    .show(ui);
                });
            });
            texts = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => {
                        Some((text.galley.text().to_owned(), text.pos.y.round()))
                    }
                    _ => None,
                })
                .collect();
        }
        let y = |needle: &str| {
            texts
                .iter()
                .find(|(text, _)| text == needle)
                .unwrap_or_else(|| panic!("{needle}: {texts:?}"))
                .1
        };
        assert!(y("line 15") < y("new text"), "removed above added");
        assert!(y("11 unchanged lines") < y("line 12"));
        assert!(y("12 unchanged lines") > y("line 18"));
        assert!(!texts.iter().any(|(text, _)| text == "line 5"));
    }
}
