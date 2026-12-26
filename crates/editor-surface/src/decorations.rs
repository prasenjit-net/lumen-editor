//! Marks drawn around the text: change bars, notes after a line's end, the
//! overview strip and the spotlight. Display only: they are placed from the text
//! layout that is already there, take no part in its cache key, and never change
//! the text, selections, history or what copying yields.
use crate::{EditorSurface, TextGeometry};
use egui::{Color32, FontFamily, FontId, Id, Pos2, Rect, Sense, Ui, pos2, vec2};
use lumen_editor_core::EditorBuffer;
use std::ops::Range;

/// Width reserved to the right of the scrollbar for the overview strip.
pub const STRIP_WIDTH: f32 = 10.0;
/// Space between the end of a line's text and its note.
const NOTE_GAP: f32 = 28.0;
/// A note with less room than this is left out rather than cut to a stub.
const NOTE_MIN_WIDTH: f32 = 110.0;
const MARK_HEIGHT: f32 = 3.0;

/// Source lines are 1-based, as the gutter numbers them, and ranges are half-open.
#[derive(Clone, Debug, PartialEq)]
pub struct LineChange {
    pub lines: Range<usize>,
    pub color: Color32,
    /// Lines were removed just above `lines.start`; nothing is left to put a bar
    /// beside, so a wedge marks the seam.
    pub removed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LineNote {
    pub line: usize,
    pub text: String,
    pub color: Color32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StripLane {
    /// The narrow left lane, for what changed.
    Changes,
    /// The rest of the strip, for problems and matches.
    Findings,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StripMark {
    pub lines: Range<usize>,
    pub color: Color32,
    pub lane: StripLane,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Spotlight {
    pub lines: Range<usize>,
    /// Painted over every other line; translucent, in the editor's background.
    pub veil: Color32,
}

/// Colors of the line holding the caret. Without them the surface derives a
/// neutral pair from the text color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CurrentLine {
    pub band: Color32,
    pub number: Color32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Decorations {
    pub changes: Vec<LineChange>,
    pub notes: Vec<LineNote>,
    /// `Some`, even when empty, reserves the strip so marks never shift the text.
    pub strip: Option<Vec<StripMark>>,
    pub spotlight: Option<Spotlight>,
    pub current_line: Option<CurrentLine>,
}

/// Where a mark for `rows` sits in a strip as tall as `strip`. A document that
/// fits keeps its marks level with their lines; a longer one is scaled down.
fn strip_span(strip: Rect, rows: Range<usize>, row_height: f32, content: f32) -> (f32, f32) {
    let scale = (strip.height() / content.max(1.0)).min(1.0);
    let top = strip.top() + rows.start as f32 * row_height * scale;
    let height = (rows.len() as f32 * row_height * scale).max(MARK_HEIGHT);
    let top = top.min(strip.bottom() - height).max(strip.top());
    (top, top + height)
}

/// The scroll offset that puts the content under a click in the viewport's middle.
fn strip_target(strip: Rect, y: f32, content: f32) -> f32 {
    let scale = (strip.height() / content.max(1.0)).min(1.0);
    ((y - strip.top()) / scale - strip.height() / 2.0)
        .clamp(0.0, (content - strip.height()).max(0.0))
}

/// Top of the `first` row and bottom of the `last`.
fn span(geometry: &TextGeometry, first: usize, last: usize) -> (f32, f32) {
    (
        geometry.row_rect(first).top(),
        geometry.row_rect(last).bottom(),
    )
}

impl EditorSurface {
    pub fn set_decorations(&mut self, decorations: Decorations) {
        self.decorations = decorations;
    }

    /// Notes after the text of their lines. A note never overlaps text: it starts
    /// past the line's end and is cut to the space left in view.
    pub(crate) fn paint_notes(
        &self,
        ui: &Ui,
        painter: &egui::Painter,
        geometry: &TextGeometry,
        text_clip: Rect,
    ) {
        if self.decorations.notes.is_empty() || self.composition.is_some() {
            return;
        }
        for note in &self.decorations.notes {
            // A folded line has no row of its own, and its header is not where
            // the note belongs.
            let Some(row) = geometry
                .row_of_line(note.line)
                .filter(|row| geometry.source_line_for_row(*row) == note.line)
            else {
                continue;
            };
            let rect = geometry.row_rect(row);
            if rect.bottom() < text_clip.top() || rect.top() > text_clip.bottom() {
                continue;
            }
            let chars = geometry
                .row_text(row)
                .trim_end_matches('\r')
                .chars()
                .count();
            let left = geometry.row_x_after(row, chars) + NOTE_GAP;
            let width = text_clip.right() - 8.0 - left;
            if width < NOTE_MIN_WIDTH {
                continue;
            }
            let font = FontId::new(self.typography.font_size * 0.88, FontFamily::Proportional);
            let mut job = egui::text::LayoutJob::simple_singleline(
                note.text.replace(['\n', '\r'], " "),
                font,
                note.color,
            );
            job.wrap = egui::text::TextWrapping::truncate_at_width(width);
            let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
            let top = rect.center().y - galley.size().y / 2.0;
            painter.galley(pos2(left, top), galley, note.color);
        }
    }

    /// Bars along the gutter's right edge, beside the lines they describe.
    pub(crate) fn paint_changes(
        &self,
        painter: &egui::Painter,
        geometry: &TextGeometry,
        gutter: Rect,
    ) {
        if self.decorations.changes.is_empty() {
            return;
        }
        let clip = painter.clip_rect();
        let right = gutter.right() - 1.0;
        for change in &self.decorations.changes {
            let Some((first, last)) = geometry.rows_of_lines(&change.lines) else {
                continue;
            };
            let (top, bottom) = span(geometry, first, last);
            if bottom < clip.top() || top > clip.bottom() {
                continue;
            }
            if change.removed {
                // Past the last line the seam is below it, not above.
                let y = if change.lines.start > geometry.source_line_for_row(first) {
                    bottom
                } else {
                    top
                };
                painter.add(egui::Shape::convex_polygon(
                    vec![
                        pos2(right - 5.0, y - 4.0),
                        pos2(right, y),
                        pos2(right - 5.0, y + 4.0),
                    ],
                    change.color,
                    egui::Stroke::NONE,
                ));
            } else {
                painter.rect_filled(
                    Rect::from_min_max(pos2(right - 3.0, top), pos2(right, bottom)),
                    0,
                    change.color,
                );
            }
        }
    }

    /// Veils everything in `area` above and below the spotlit lines.
    pub(crate) fn paint_spotlight(
        &self,
        painter: &egui::Painter,
        geometry: &TextGeometry,
        area: Rect,
    ) {
        let Some(spotlight) = &self.decorations.spotlight else {
            return;
        };
        let Some((first, last)) = geometry.rows_of_lines(&spotlight.lines) else {
            return;
        };
        let (top, bottom) = span(geometry, first, last);
        for (from, to) in [
            (area.top(), top.min(area.bottom())),
            (bottom.max(area.top()), area.bottom()),
        ] {
            if to > from {
                painter.rect_filled(
                    Rect::from_min_max(pos2(area.left(), from), pos2(area.right(), to)),
                    0,
                    spotlight.veil,
                );
            }
        }
    }

    /// The strip right of the scrollbar. A click brings that part of the document
    /// to the middle of the view; the caret stays where it is.
    pub(crate) fn overview_strip(
        &mut self,
        ui: &Ui,
        id: Id,
        strip: Rect,
        geometry: &TextGeometry,
        buffer: &EditorBuffer,
    ) {
        let Some(marks) = &self.decorations.strip else {
            return;
        };
        let height = geometry.height();
        let content = height + 8.0;
        let row_height = height / geometry.row_count().max(1) as f32;
        let painter = ui.painter().with_clip_rect(strip.intersect(ui.clip_rect()));
        // Many marks can land on one pixel; painting each only once keeps a
        // search with thousands of matches cheap. Later marks cover earlier ones.
        let mut last: Option<(StripLane, Color32, i32)> = None;
        for mark in marks {
            let Some((first, end)) = geometry.rows_of_lines(&mark.lines) else {
                continue;
            };
            let (top, bottom) = strip_span(strip, first..end + 1, row_height, content);
            let key = (mark.lane, mark.color, top as i32);
            if last == Some(key) && bottom - top <= MARK_HEIGHT {
                continue;
            }
            last = Some(key);
            let (left, right) = match mark.lane {
                StripLane::Changes => (strip.left() + 1.0, strip.left() + 3.0),
                StripLane::Findings => (strip.left() + 4.0, strip.right() - 1.0),
            };
            painter.rect_filled(
                Rect::from_min_max(pos2(left, top), pos2(right, bottom)),
                1,
                mark.color,
            );
        }
        if self.cues.current_line
            && let Some(colors) = self.decorations.current_line
        {
            let head = buffer.selections().selections()[buffer.selections().primary_index()].head;
            let y = geometry.caret_rect(head).center().y - geometry.origin.y;
            let row = (y / row_height.max(1.0)) as usize;
            let (top, _) = strip_span(strip, row..row + 1, row_height, content);
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(strip.left(), top), vec2(strip.width(), 1.0)),
                0,
                colors.number,
            );
        }
        let response = ui
            .interact(strip, id.with("overview"), Sense::click_and_drag())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if ui.is_enabled()
            && (response.clicked() || response.dragged())
            && let Some(pointer) = response.interact_pointer_pos()
        {
            self.scroll_to_y = Some(strip_target(strip, pointer.y, content));
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip() -> Rect {
        Rect::from_min_size(pos2(0.0, 100.0), vec2(10.0, 400.0))
    }

    #[test]
    fn a_document_that_fits_keeps_marks_level_with_their_lines() {
        assert_eq!(strip_span(strip(), 3..5, 20.0, 200.0), (160.0, 200.0));
    }

    #[test]
    fn a_long_document_is_scaled_and_its_last_line_stays_inside() {
        let (top, bottom) = strip_span(strip(), 500..501, 20.0, 20_000.0);
        assert_eq!(top, 300.0);
        assert_eq!(bottom - top, MARK_HEIGHT);
        let (_, bottom) = strip_span(strip(), 999..1000, 20.0, 20_000.0);
        assert!(bottom <= strip().bottom());
    }

    #[test]
    fn clicking_the_strip_centres_that_part_and_stays_in_range() {
        assert_eq!(strip_target(strip(), 300.0, 20_000.0), 9_800.0);
        assert_eq!(strip_target(strip(), 100.0, 20_000.0), 0.0);
        assert_eq!(strip_target(strip(), 500.0, 20_000.0), 19_600.0);
        assert_eq!(
            strip_target(strip(), 300.0, 200.0),
            0.0,
            "nothing to scroll"
        );
    }
}
