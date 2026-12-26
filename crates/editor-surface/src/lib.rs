//! Runnable backend spike, intentionally not linked into the Lumen workbench.
mod accessibility;
mod commands;
mod composition_ui;
mod cues;
mod decorations;
mod folding;
mod geometry;
mod gutter;
mod input;
mod shaping;
mod visual_navigation;

pub use cues::Cues;
pub use decorations::{
    CurrentLine, Decorations, LineChange, LineNote, STRIP_WIDTH, Spotlight, StripLane, StripMark,
};
use egui::{
    Align2, Color32, FontId, Id, Pos2, Rect, Response, ScrollArea, Sense, Stroke, Ui, vec2,
};
use geometry::LayoutConfig;
pub use geometry::TextGeometry;
use lumen_editor_core::syntax::{Kind, Language};
use lumen_editor_core::{
    CaretAffinity, Composition, EditorBuffer, FoldRange, Indentation, SelectionClipboard,
};
use lumen_language_services::TokenClass;
pub use shaping::Shaper;
use std::cell::RefCell;
use std::sync::Arc;
use std::{collections::BTreeSet, ops::Range};
use unicode_segmentation::UnicodeSegmentation;

const GEOMETRY_CACHE_LIMIT: usize = 20;

#[derive(Default)]
pub struct EditorSurface {
    cues: Cues,
    decorations: Decorations,
    typography: Typography,
    indentation: Indentation,
    pairing: PairingOptions,
    syntax: Option<(Language, SyntaxPalette)>,
    language: Option<Language>,
    semantic: Option<std::sync::Arc<Vec<lumen_language_services::TokenSpan>>>,
    widget: Option<Id>,
    drag_anchor: Option<DragSelection>,
    pending_shortcut_text: bool,
    composition: Option<Composition>,
    composition_cancelled: bool,
    clipboard: Option<SelectionClipboard>,
    vertical_goals: Option<commands::VerticalGoals>,
    reveal: Option<usize>,
    scroll_to_y: Option<f32>,
    gutter_id: Option<Id>,
    gutter_drag: Option<(std::ops::Range<usize>, u64)>,
    fold_ranges: Vec<FoldRange>,
    collapsed: BTreeSet<usize>,
    fold_intervals: Vec<(usize, Range<usize>)>,
    fold_icons: Option<(&'static str, &'static str)>,
    folds_changed: bool,
    fold_suspended: bool,
    diff_lines: Option<(BTreeSet<usize>, Color32)>,
    pub notice: Option<String>,
    shaper: Option<Shaper>,
    shape_cache: RefCell<Option<CachedShape>>,
    /// Recently displayed layouts, reused while their inputs are unchanged.
    geometry_cache: RefCell<Vec<CachedGeometry>>,
}

/// The typeface of code: the platform's monospace font or a bundled one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditorFont {
    #[default]
    Platform,
    Hack,
    JetBrainsMono,
}

impl EditorFont {
    /// The font a settings value names; anything unknown is the platform font.
    pub fn named(name: &str) -> Self {
        match name {
            "Hack" => Self::Hack,
            "JetBrains Mono" => Self::JetBrainsMono,
            _ => Self::Platform,
        }
    }

    /// The egui font; the application registers the bundled families.
    pub fn font_id(self, size: f32) -> FontId {
        match self {
            Self::Platform => FontId::monospace(size),
            Self::Hack => FontId::new(size, egui::FontFamily::Name("lumen-hack".into())),
            Self::JetBrainsMono => {
                FontId::new(size, egui::FontFamily::Name("JetBrains Mono".into()))
            }
        }
    }

    pub(crate) fn shaping_family(self) -> cosmic_text::Family<'static> {
        match self {
            Self::Platform => cosmic_text::Family::Monospace,
            Self::Hack => cosmic_text::Family::Name("Hack"),
            Self::JetBrainsMono => cosmic_text::Family::Name("JetBrains Mono"),
        }
    }
}

/// Display-only configuration; never changes text, selections or history.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Typography {
    pub font_size: f32,
    pub line_height: f32,
    pub font: EditorFont,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairingOptions {
    pub auto_closing_brackets: bool,
    pub auto_closing_quotes: bool,
    pub bracket_matching: bool,
}

impl Default for PairingOptions {
    fn default() -> Self {
        Self {
            auto_closing_brackets: true,
            auto_closing_quotes: true,
            bracket_matching: true,
        }
    }
}
impl Default for Typography {
    fn default() -> Self {
        Self {
            font_size: 14.0,
            line_height: 18.0,
            font: EditorFont::Platform,
        }
    }
}
impl Typography {
    pub fn font_id(self) -> FontId {
        self.font.font_id(self.font_size)
    }
}

/// Everything a document layout depends on besides the text itself. An unchanged
/// key means the previous frame's layout is still exact.
struct GeometryKey {
    widget: Option<Id>,
    buffer: u64,
    revision: u64,
    len: usize,
    typography: Typography,
    language: Option<Language>,
    syntax: Option<(Language, SyntaxPalette)>,
    /// Held (not just compared by address) so a freed-and-reused allocation can
    /// never be mistaken for the same token list.
    semantic: Option<std::sync::Arc<Vec<lumen_language_services::TokenSpan>>>,
    folds: Vec<Range<usize>>,
    text_color: Color32,
    pixels_per_point: f32,
}

impl GeometryKey {
    fn matches(&self, other: &Self) -> bool {
        let same_semantic = match (&self.semantic, &other.semantic) {
            (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        self.widget == other.widget
            && self.buffer == other.buffer
            && self.revision == other.revision
            && self.len == other.len
            && self.typography == other.typography
            && self.language == other.language
            && self.syntax == other.syntax
            && same_semantic
            && self.folds == other.folds
            && self.text_color == other.text_color
            && self.pixels_per_point == other.pixels_per_point
    }
}

struct CachedGeometry {
    key: GeometryKey,
    geometry: TextGeometry,
    fonts: egui::FontDefinitions,
}

struct CachedShape {
    visual: Arc<str>,
    typography: Typography,
    pixels_per_point: f32,
    text_color: Color32,
    layout: Arc<shaping::ShapedLayout>,
}

#[derive(Clone)]
enum DragSelection {
    Linear {
        anchor: usize,
        revision: u64,
        affinity: CaretAffinity,
    },
    Additive {
        anchor: usize,
        revision: u64,
        affinity: CaretAffinity,
        previous: Vec<(
            lumen_editor_core::Selection,
            lumen_editor_core::SelectionAffinity,
        )>,
    },
    Column {
        origin: Pos2,
        revision: u64,
    },
}

impl DragSelection {
    fn revision(&self) -> u64 {
        match self {
            Self::Linear { revision, .. }
            | Self::Additive { revision, .. }
            | Self::Column { revision, .. } => *revision,
        }
    }
}

pub struct SurfaceOutput {
    pub response: Response,
    pub geometry: TextGeometry,
    pub text_clip: Rect,
    pub gutter: Rect,
    pub carets: Vec<Rect>,
    pub ime_cursor: Option<Rect>,
    pub folded_headers: Option<BTreeSet<usize>>,
    /// Vertical scroll offset in pixels after drawing.
    pub scroll_y: f32,
}

impl EditorSurface {
    pub fn set_diff_lines(&mut self, lines: Option<&BTreeSet<usize>>, color: Color32) {
        self.diff_lines = lines.map(|lines| (lines.clone(), color));
    }
    pub fn set_language(&mut self, language: Language) {
        self.language = (language != Language::Plain).then_some(language);
    }
    /// Server semantic spans in source byte coordinates. The caller must pass
    /// them only while they match the buffer's current revision.
    pub fn set_semantic_tokens(
        &mut self,
        spans: Option<std::sync::Arc<Vec<lumen_language_services::TokenSpan>>>,
    ) {
        self.semantic = spans;
    }
    pub fn set_indentation(&mut self, indentation: Indentation) {
        self.indentation = indentation;
    }
    /// Turn the current-line band and indent guides on or off. Display only.
    pub fn set_cues(&mut self, cues: Cues) {
        self.cues = cues;
    }

    pub fn set_pairing(&mut self, pairing: PairingOptions) {
        self.pairing = pairing;
    }
    pub fn set_syntax(&mut self, syntax: Option<(Language, SyntaxPalette)>) {
        self.syntax = syntax.filter(|(language, _)| *language != Language::Plain);
    }
    /// Defer relayout during composition/drag to preserve their layout authority.
    pub fn set_typography(&mut self, typography: Typography) -> bool {
        if !typography.font_size.is_finite()
            || !typography.line_height.is_finite()
            || !(8.0..=48.0).contains(&typography.font_size)
            || !(typography.font_size..=80.0).contains(&typography.line_height)
            || self.composition.is_some()
            || self.drag_anchor.is_some()
            || self.gutter_drag.is_some()
        {
            return false;
        }
        if self.typography != typography {
            self.typography = typography;
            self.vertical_goals = None;
            self.shape_cache.borrow_mut().take();
        }
        true
    }
    pub fn clear_clipboard(&mut self) {
        self.clipboard = None;
    }
    /// Jump the viewport to this vertical offset (pixels) on the next `show`.
    pub fn set_scroll_y(&mut self, y: Option<f32>) {
        self.scroll_to_y = y;
    }
    pub fn reveal(&mut self, byte: usize) {
        self.reveal = Some(byte);
    }
    pub fn with_shaper(shaper: Shaper) -> Self {
        Self {
            shaper: Some(shaper),
            ..Self::default()
        }
    }

    pub(crate) fn geometry(
        &self,
        ui: &Ui,
        buffer: &EditorBuffer,
        origin: Pos2,
        composition: Option<&Composition>,
    ) -> TextGeometry {
        let text = buffer.text();
        let folds = if composition.is_some() {
            Vec::new()
        } else {
            self.active_fold_intervals()
        };
        // Laying out the whole document is linear in its size, so an unchanged
        // document (scrolling, caret blink, hover) reuses the last layout. An
        // in-progress composition changes the text projection, so it never caches.
        let key = composition.is_none().then(|| GeometryKey {
            widget: self.widget,
            buffer: buffer.identity(),
            revision: buffer.revision(),
            len: text.len(),
            typography: self.typography,
            language: self.language,
            syntax: self.syntax,
            semantic: self.semantic.clone(),
            folds: folds.clone(),
            text_color: ui.visuals().text_color(),
            pixels_per_point: ui.ctx().pixels_per_point(),
        });
        if let Some(key) = &key {
            let mut cache = self.geometry_cache.borrow_mut();
            if let Some(index) = cache.iter().position(|cached| {
                cached.key.matches(key) && ui.fonts(|fonts| fonts.definitions() == &cached.fonts)
            }) {
                let cached = cache.remove(index);
                let mut geometry = cached.geometry.clone();
                geometry.origin = origin;
                cache.push(cached);
                return geometry;
            }
        }
        let geometry = TextGeometry::layout_typography(
            ui,
            text,
            origin,
            composition,
            LayoutConfig {
                typography: self.typography,
                language: self.language,
                syntax: self.syntax,
                semantic: self.semantic.clone(),
                // A shaper draws the text itself; egui's whole-document layout
                // would only be thrown away.
                galley: self.shaper.is_none(),
            },
            &folds,
        );
        let geometry = {
            let mut geometry = geometry;
            if let Some(shaper) = &self.shaper {
                // Reuse the shape only for the same visual text, typography, scale
                // and text colour. Source/preedit mappings remain owned by this
                // geometry instance. A changed text keeps every shaped line that
                // is still identical, so an edit re-shapes only what it touched.
                let pixels_per_point = ui.ctx().pixels_per_point();
                let text_color = ui.visuals().text_color();
                let mut cache = self.shape_cache.borrow_mut();
                let layout = if let Some(cached) = &*cache
                    && (Arc::ptr_eq(&cached.visual, &geometry.visual)
                        || *cached.visual == *geometry.visual)
                    && cached.typography == self.typography
                    && cached.pixels_per_point == pixels_per_point
                    && cached.text_color == text_color
                {
                    cached.layout.clone()
                } else {
                    let layout = Arc::new(shaper.layout_after(
                        geometry.visual_text(),
                        self.typography,
                        cache.as_ref().map(|previous| previous.layout.as_ref()),
                    ));
                    *cache = Some(CachedShape {
                        visual: geometry.visual.clone(),
                        typography: self.typography,
                        pixels_per_point,
                        text_color,
                        layout: layout.clone(),
                    });
                    layout
                };
                geometry.shaped = Some(layout);
            }
            geometry
        };
        if let Some(key) = key {
            let mut cache = self.geometry_cache.borrow_mut();
            cache.retain(|cached| cached.key.widget != key.widget);
            // Bound retention to recently displayed document layouts per surface.
            if cache.len() >= GEOMETRY_CACHE_LIMIT {
                cache.remove(0);
            }
            cache.push(CachedGeometry {
                key,
                geometry: geometry.clone(),
                fonts: ui.fonts(|fonts| fonts.definitions().clone()),
            });
        }
        geometry
    }
    /// Paints the current-line band and indent guides behind the text and
    /// returns the rows that hold a caret (for the gutter). Everything is placed
    /// from the same geometry as the text, and nothing here moves a caret.
    fn paint_cues(
        &self,
        ui: &Ui,
        painter: &egui::Painter,
        geometry: &TextGeometry,
        buffer: &EditorBuffer,
        text_clip: Rect,
        response: &egui::Response,
    ) -> BTreeSet<usize> {
        let mut active_rows = BTreeSet::new();
        if (!self.cues.current_line && !self.cues.indent_guides) || self.composition.is_some() {
            return active_rows;
        }
        let rows = geometry.row_rects();
        let focused = response.has_focus();
        if self.cues.current_line && focused {
            for selection in buffer.selections().selections() {
                if selection.range().is_empty()
                    && let Some(row) =
                        geometry.row_at_y(&rows, geometry.caret_rect(selection.head).center().y)
                {
                    active_rows.insert(row);
                }
            }
            let band = self
                .decorations
                .current_line
                .map_or(ui.visuals().text_color().linear_multiply(0.07), |colors| {
                    colors.band
                });
            for row in &active_rows {
                let rect = rows[*row];
                painter.rect_filled(
                    Rect::from_min_max(
                        egui::pos2(text_clip.left(), rect.top()),
                        egui::pos2(text_clip.right(), rect.bottom()),
                    ),
                    0.0,
                    band,
                );
            }
        }
        if self.cues.indent_guides {
            let width = self.indentation.effective(buffer.text()).width.max(1);
            let raw = |row: usize| cues::level_of(geometry.row_text(row), width);
            let visible =
                |rect: &Rect| rect.bottom() >= text_clip.top() && rect.top() <= text_clip.bottom();
            // Measure one indentation step from a visible indented row, so the
            // guides follow whatever the font and tab rendering actually do.
            let step = rows
                .iter()
                .enumerate()
                .filter(|(_, rect)| visible(rect))
                .find_map(|(row, _)| {
                    let columns = cues::leading_columns(geometry.row_text(row), width)?;
                    let chars = geometry
                        .row_text(row)
                        .chars()
                        .take_while(|ch| ch.is_whitespace())
                        .count();
                    (columns > 0).then(|| {
                        (geometry.row_x_after(row, chars) - geometry.origin.x) / columns as f32
                            * width as f32
                    })
                });
            if let Some(step) = step.filter(|step| *step > 1.0) {
                let faint = ui.visuals().text_color().linear_multiply(0.14);
                let strong = ui.visuals().text_color().linear_multiply(0.38);
                let block = focused
                    .then(|| {
                        let caret_row = geometry.row_at_y(
                            &rows,
                            geometry
                                .caret_rect(
                                    buffer.selections().selections()
                                        [buffer.selections().primary_index()]
                                    .head,
                                )
                                .center()
                                .y,
                        )?;
                        cues::enclosing_block(&raw, rows.len(), caret_row)
                    })
                    .flatten();
                for (row, rect) in rows.iter().enumerate().filter(|(_, rect)| visible(rect)) {
                    for guide in 0..cues::resolved_level(&raw, rows.len(), row) {
                        let emphasised = block
                            .as_ref()
                            .is_some_and(|(index, range)| *index == guide && range.contains(&row));
                        painter.vline(
                            (geometry.origin.x + guide as f32 * step).round() + 0.5,
                            rect.y_range(),
                            Stroke::new(1.0_f32, if emphasised { strong } else { faint }),
                        );
                    }
                }
            }
        }
        active_rows
    }

    pub fn show(&mut self, ui: &mut Ui, id: Id, buffer: &mut EditorBuffer) -> SurfaceOutput {
        self.fold_suspended = false;
        self.folds_changed = false;
        self.reveal_hidden_selections(buffer);
        self.reveal_hidden_target(buffer.text());
        if self.widget.is_some_and(|widget| widget != id) {
            self.shape_cache.borrow_mut().take();
            buffer.break_undo_group();
            if self.composition.is_some() {
                self.notice = Some("Composition cancelled: editor identity changed".into());
            }
            self.composition = None;
            self.composition_cancelled = true;
            self.drag_anchor = None;
            self.vertical_goals = None;
            self.gutter_drag = None;
        }
        self.widget = Some(id);
        let viewport_origin = ui.cursor().min;
        ui.spacing_mut().scroll.floating = false;
        // The bars are painted in the widgets' text color, which is too loud for
        // something this large and always visible.
        let bar = ui.visuals().weak_text_color();
        let widgets = &mut ui.visuals_mut().widgets;
        widgets.inactive.fg_stroke.color = bar.gamma_multiply(0.35);
        widgets.hovered.fg_stroke.color = bar.gamma_multiply(0.6);
        widgets.active.fg_stroke.color = bar.gamma_multiply(0.8);
        // Reserve the strip before the scroll area claims the whole width.
        let outer = ui.available_rect_before_wrap();
        if self.decorations.strip.is_some() {
            ui.set_max_width((outer.width() - STRIP_WIDTH).max(0.0));
        }
        let mut area = ScrollArea::both()
            .id_salt(id.with("scroll"))
            .animated(false)
            .auto_shrink([false, false]);
        if let Some(y) = self.scroll_to_y.take() {
            area = area.vertical_scroll_offset(y);
        }
        let scrolled = area.show_viewport(ui, |ui, viewport| {
            let initial = self.geometry(
                ui,
                buffer,
                Pos2::ZERO,
                self.composition
                    .as_ref()
                    .filter(|composition| composition.is_current(buffer)),
            );
            let gutter_width =
                ui.fonts_mut(|fonts| {
                    fonts.layout_no_wrap(
                        initial.source_line_count().to_string(),
                        self.typography.font_id(),
                        ui.visuals().weak_text_color(),
                    )
                })
                .size()
                .x + 24.0;
            let (_, content) = ui.allocate_space(vec2(
                (initial.size().x + gutter_width + 16.0).max(viewport.width()),
                (initial.size().y + 8.0).max(viewport.height()),
            ));
            let gutter =
                Rect::from_min_size(viewport_origin, vec2(gutter_width, viewport.height()));
            let text_clip = ui.clip_rect().intersect(Rect::from_min_max(
                Pos2::new(gutter.right(), ui.clip_rect().top()),
                ui.clip_rect().max,
            ));
            let origin = content.min + vec2(gutter_width + 8.0, 4.0);
            let mut response = ui
                .interact(content.intersect(text_clip), id, Sense::click_and_drag())
                .on_hover_cursor(egui::CursorIcon::Text);
            let before_selection = buffer.selections().clone();
            let before_preedit = self
                .composition
                .as_ref()
                .map(|composition| composition.preedit().to_owned());
            let text_changed = self.handle_input(ui, &response, text_clip, origin, buffer);
            if text_changed {
                self.fold_suspended = true;
            } else {
                self.reveal_hidden_selections(buffer);
            }
            if text_changed {
                response.mark_changed();
                ui.ctx().request_repaint();
            }
            let geometry = if !text_changed
                && !self.fold_suspended
                && before_preedit.as_deref() == self.composition.as_ref().map(Composition::preedit)
            {
                // The sizing pass already laid out this exact source and
                // preedit. Reuse it for painting and pointer authority;
                // translation changes no byte/character mapping.
                let mut geometry = initial;
                geometry.origin = origin;
                geometry
            } else {
                self.geometry(ui, buffer, origin, self.composition.as_ref())
            };
            let painter = ui.painter().with_clip_rect(text_clip);
            geometry.prepare_visible(text_clip);
            if let Some((lines, color)) = &self.diff_lines {
                for (row, rect) in geometry.row_rects().into_iter().enumerate() {
                    if lines.contains(&geometry.source_line_for_row(row)) {
                        painter.rect_filled(
                            Rect::from_min_max(
                                egui::pos2(text_clip.left(), rect.top()),
                                egui::pos2(text_clip.right(), rect.bottom()),
                            ),
                            0.0,
                            *color,
                        );
                    }
                }
            }
            let active_rows =
                self.paint_cues(ui, &painter, &geometry, buffer, text_clip, &response);
            for (index, selection) in buffer.selections().selections().iter().enumerate() {
                if geometry.preedit_rects().is_some()
                    && index == buffer.selections().primary_index()
                {
                    continue;
                }
                for rect in geometry.selection_rects(selection.range()) {
                    painter.rect_filled(rect, 0, ui.visuals().selection.bg_fill);
                }
            }
            geometry.paint(ui, &painter);
            self.paint_notes(ui, &painter, &geometry, text_clip);
            self.paint_spotlight(&painter, &geometry, text_clip);
            if self.pairing.bracket_matching && self.composition.is_none() && response.has_focus() {
                let primary = buffer.selections().selections()[buffer.selections().primary_index()];
                if primary.range().is_empty()
                    && let Some((left, right)) = lumen_editor_core::matching_brackets_where(
                        buffer.text(),
                        primary.head,
                        |byte| geometry.is_code_byte(byte),
                    )
                {
                    for range in [left, right] {
                        for rect in geometry.selection_rects(range) {
                            painter.rect_stroke(
                                rect,
                                1,
                                Stroke::new(1.0_f32, ui.visuals().selection.stroke.color),
                                egui::StrokeKind::Inside,
                            );
                        }
                    }
                }
            }
            let carets: Vec<_> = buffer
                .selections()
                .selections()
                .iter()
                .zip(buffer.selections().affinities())
                .map(|(selection, affinity)| {
                    geometry.caret_with_affinity(selection.head, affinity.head)
                })
                .collect();
            accessibility::publish(ui, &response, &geometry, buffer);
            if let Some(byte) = self.reveal.take().filter(|byte| {
                *byte <= buffer.text().len() && buffer.text().is_char_boundary(*byte)
            }) {
                // Find can point inside a grapheme; reveal its nearest legal boundary.
                let byte = buffer
                    .text()
                    .grapheme_indices(true)
                    .map(|(offset, _)| offset)
                    .chain([buffer.text().len()])
                    .rfind(|offset| *offset <= byte)
                    .unwrap_or(0);
                ui.scroll_to_rect(geometry.caret_rect(byte), None);
            }
            let mut ime_cursor = None;
            if response.changed()
                || before_selection != *buffer.selections()
                || before_preedit.as_deref() != self.composition.as_ref().map(Composition::preedit)
            {
                ui.scroll_to_rect(
                    geometry
                        .preedit_rects()
                        .map_or(carets[buffer.selections().primary_index()], |(_, end)| end)
                        .expand(2.0),
                    None,
                );
            }
            if response.has_focus() && ui.is_enabled() {
                ui.memory_mut(|memory| {
                    memory.set_focus_lock_filter(
                        id,
                        egui::EventFilter {
                            escape: true,
                            horizontal_arrows: true,
                            vertical_arrows: true,
                            tab: true,
                        },
                    )
                });
                for (index, caret) in carets.iter().enumerate() {
                    if geometry.preedit_rects().is_some()
                        && index == buffer.selections().primary_index()
                    {
                        continue;
                    }
                    let width: f32 = if index == buffer.selections().primary_index() {
                        2.0
                    } else {
                        1.0
                    };
                    painter.line_segment(
                        [caret.left_top(), caret.left_bottom()],
                        Stroke::new(
                            width,
                            if self.composition.is_some() {
                                ui.visuals().weak_text_color()
                            } else {
                                ui.visuals().text_color()
                            },
                        ),
                    );
                }
                let cursor = self
                    .paint_preedit(ui, &geometry, text_clip)
                    .unwrap_or(carets[buffer.selections().primary_index()]);
                let transform = ui
                    .ctx()
                    .layer_transform_to_global(ui.layer_id())
                    .unwrap_or_default();
                ui.output_mut(|output| {
                    output.ime = text_clip
                        .intersects(cursor)
                        .then_some(egui::output::IMEOutput {
                            rect: transform * text_clip,
                            cursor_rect: transform * cursor,
                        });
                    output.mutable_text_under_cursor = response.hovered();
                });
                ime_cursor = text_clip.intersects(cursor).then_some(cursor);
            }
            let gutter_painter = ui
                .painter()
                .with_clip_rect(gutter.intersect(ui.clip_rect()));
            gutter_painter.rect_filled(gutter, 0, ui.visuals().panel_fill);
            for (index, row) in geometry.row_rects().iter().enumerate() {
                // Gutter labels share text row geometry, but only visible
                // rows need paint commands. Use vertical overlap so empty
                // lines (zero-width text rows) keep their numbers.
                if row.bottom() < gutter_painter.clip_rect().top()
                    || row.top() > gutter_painter.clip_rect().bottom()
                {
                    continue;
                }
                gutter_painter.text(
                    Pos2::new(gutter.right() - 8.0, row.top()),
                    Align2::RIGHT_TOP,
                    geometry.source_line_for_row(index).to_string(),
                    self.typography.font_id(),
                    // The caret's line number stands out from the rest.
                    if active_rows.contains(&index) {
                        self.decorations
                            .current_line
                            .map_or(ui.visuals().text_color(), |colors| colors.number)
                    } else {
                        ui.visuals().weak_text_color()
                    },
                );
                if let Some(range) = self
                    .fold_ranges
                    .iter()
                    .find(|range| range.header + 1 == geometry.source_line_for_row(index))
                    && let Some((collapsed_icon, expanded_icon)) = self.fold_icons
                {
                    let collapsed = self.collapsed.contains(&range.header);
                    let hovered = ui.input(|input| {
                        input.pointer.hover_pos().is_some_and(|pointer| {
                            pointer.x >= gutter.left() + 2.0
                                && pointer.x < gutter.left() + 20.0
                                && row.top() <= pointer.y
                                && pointer.y < row.bottom()
                        })
                    });
                    if collapsed || hovered {
                        gutter_painter.text(
                            Pos2::new(gutter.left() + 3.0, row.center().y),
                            Align2::LEFT_CENTER,
                            if collapsed {
                                collapsed_icon
                            } else {
                                expanded_icon
                            },
                            FontId::proportional(13.0),
                            ui.visuals().weak_text_color(),
                        );
                    }
                }
            }
            self.paint_changes(&gutter_painter, &geometry, gutter);
            self.paint_spotlight(&gutter_painter, &geometry, gutter);
            self.gutter_input(ui, id, gutter, &geometry, buffer);
            SurfaceOutput {
                response,
                geometry,
                text_clip,
                gutter,
                carets,
                ime_cursor,
                folded_headers: self.folds_changed.then(|| self.collapsed.clone()),
                scroll_y: 0.0,
            }
        });
        if self.decorations.strip.is_some() {
            let strip = Rect::from_min_max(
                Pos2::new(outer.right() - STRIP_WIDTH, scrolled.inner_rect.top()),
                Pos2::new(outer.right(), scrolled.inner_rect.bottom()),
            );
            self.overview_strip(ui, id, strip, &scrolled.inner.geometry, buffer);
        }
        SurfaceOutput {
            scroll_y: scrolled.state.offset.y,
            ..scrolled.inner
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct SyntaxPalette {
    pub comment: egui::Color32,
    pub string: egui::Color32,
    pub number: egui::Color32,
    pub keyword: egui::Color32,
    pub type_name: egui::Color32,
    pub function: egui::Color32,
    pub property: egui::Color32,
    pub tag: egui::Color32,
}
/// Foreground colors for `text`, sorted by byte range, using the same
/// highlighter the editor uses. For read-only views that draw text themselves.
pub fn syntax_colors(
    text: &str,
    language: Language,
    palette: SyntaxPalette,
) -> Vec<(Range<usize>, Color32)> {
    geometry::highlight(text, language, &[])
        .into_iter()
        .map(|span| {
            let color = span.color(palette);
            (span.range, color)
        })
        .collect()
}

impl SyntaxPalette {
    pub(crate) fn color(self, kind: Kind) -> egui::Color32 {
        match kind {
            Kind::Comment => self.comment,
            Kind::String => self.string,
            Kind::Number => self.number,
            Kind::Keyword => self.keyword,
            Kind::Type => self.type_name,
            Kind::Function => self.function,
            Kind::Property => self.property,
            Kind::Tag => self.tag,
        }
    }

    pub(crate) fn language_token_color(self, class: TokenClass) -> egui::Color32 {
        match class {
            TokenClass::Comment => self.comment,
            TokenClass::String | TokenClass::Escape => self.string,
            TokenClass::Number | TokenClass::Boolean | TokenClass::Constant => self.number,
            TokenClass::Keyword
            | TokenClass::Operator
            | TokenClass::Punctuation
            | TokenClass::Attribute
            | TokenClass::Macro => self.keyword,
            TokenClass::Type | TokenClass::Namespace => self.type_name,
            TokenClass::Function | TokenClass::Method => self.function,
            TokenClass::Parameter | TokenClass::Variable | TokenClass::Property => self.property,
            TokenClass::Tag | TokenClass::Selector | TokenClass::Heading | TokenClass::Invalid => {
                self.tag
            }
        }
    }
}

#[cfg(test)]
mod tests;
