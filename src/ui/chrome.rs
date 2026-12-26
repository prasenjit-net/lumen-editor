use super::Workbench;
use crate::app::view_state::LanguageServerStatus;
use crate::{app::command::Command, icon};
use eframe::egui::{self, Color32, Frame, Margin, RichText, TopBottomPanel};

/// Height of the status line.
pub(super) const STATUS_HEIGHT: f32 = 30.0;
const TEXT: f32 = 12.0;
/// Room for the sidebar and bottom panel toggles at the right edge.
const TOGGLES_WIDTH: f32 = 60.0;

impl Workbench<'_> {
    pub(crate) fn status_bar(&mut self, ctx: &egui::Context) {
        let colors = crate::ui::theme::palette(&ctx.style().visuals);
        let info = self.status_document_info();
        let (errors, warnings) = self.status_diagnostic_counts();
        let problems_label = format!("{} {errors}  {} {warnings}", icon::ERROR, icon::WARNING);
        let position_label = info.position.map(|(line, column)| {
            let mut label = format!("Line {line}, column {column}");
            if info.selected > 0 {
                label.push_str(&format!(" ({} selected)", info.selected));
            }
            label
        });
        let meta_label = match (&info.image, info.eol) {
            (Some(summary), _) => summary.clone(),
            (None, Some(eol)) => format!(
                "{}{}   UTF-8   {}",
                info.cursors,
                info.language,
                eol.label()
            ),
            (None, None) => String::new(),
        };
        let lsp = self.view.language_server_status.as_ref().map(lsp_label);
        // A running Git operation takes the message slot; otherwise the newest
        // notice, which fades out on its own.
        let now = ctx.input(|input| input.time);
        let busy_op = self
            .view
            .source_control
            .loading
            .then_some(self.view.source_control.active_op)
            .flatten();
        let mut message_color = None;
        let (message, message_opacity, message_glyph) = match busy_op {
            Some(op) => (format!("{}…", op.progress()), 1.0, None),
            None => match self.view.notices.status_line(now) {
                Some((notice, opacity)) => {
                    message_color = Some(super::notices::severity_color(&colors, notice.severity));
                    (
                        notice.text.clone(),
                        opacity,
                        super::notices::glyph(notice.severity),
                    )
                }
                None => (String::new(), 1.0, None),
            },
        };
        TopBottomPanel::bottom("status")
            .exact_height(STATUS_HEIGHT)
            .show_separator_line(false)
            .frame(
                Frame::default()
                    .fill(colors.canvas)
                    .inner_margin(Margin::symmetric(12, 0)),
            )
            .show(ctx, |ui| {
                Frame::default().fill(colors.canvas).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    let font = egui::FontId::proportional(TEXT);
                    let width = |ui: &egui::Ui, text: &str| {
                        ui.fonts_mut(|fonts| {
                            fonts
                                .layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE)
                                .size()
                                .x
                        })
                    };
                    ui.horizontal(|ui| {
                        let gap = ui.spacing().item_spacing.x;
                        let problems_width = width(ui, &problems_label) + 2.0 * gap;
                        // Reserve the right-hand facts first so a long transient
                        // message can never push them (or the counts) off screen.
                        // Under pressure the language/EOL facts go first, then the
                        // language-server state; the cursor position, the problem counts
                        // and the panel toggles always stay.
                        let right_width = |ui: &egui::Ui, meta: bool, server: bool| {
                            let mut right = TOGGLES_WIDTH + gap;
                            if meta {
                                right += width(ui, &meta_label) + gap;
                            }
                            if let Some(label) = &position_label {
                                right += width(ui, label) + gap;
                            }
                            if server && let Some((label, ..)) = &lsp {
                                right += width(ui, label) + gap;
                            }
                            right
                        };
                        let total = ui.available_width();
                        let budget = total * 0.7;
                        let mut show_meta = true;
                        let mut show_server = true;
                        if right_width(ui, show_meta, show_server) > budget {
                            show_meta = false;
                        }
                        if right_width(ui, show_meta, show_server) > budget {
                            show_server = false;
                        }
                        let right = right_width(ui, show_meta, show_server).min(budget);
                        let left = (total - right - gap).max(0.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(left, STATUS_HEIGHT),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.scope(|ui| {
                                    ui.set_max_width((left - problems_width).max(0.0));
                                    let ink = colors.text.gamma_multiply(message_opacity);
                                    if busy_op.is_some() {
                                        ui.add(egui::Spinner::new().size(12.0).color(colors.info));
                                    } else if let Some(glyph) = message_glyph {
                                        let tint = message_color.unwrap_or(colors.text);
                                        ui.label(
                                            RichText::new(glyph)
                                                .size(TEXT)
                                                .color(tint.gamma_multiply(message_opacity)),
                                        );
                                    }
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&message).size(TEXT).color(ink),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(&message);
                                });
                                if super::widgets::status_item(ui, |ui| {
                                    ui.add(
                                        egui::Button::new(problem_counts(
                                            &colors, errors, warnings,
                                        ))
                                        .frame(false),
                                    )
                                })
                                .on_hover_text("Show Problems")
                                .clicked()
                                {
                                    self.command(Command::ToggleProblems);
                                }
                            },
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            self.panel_toggles(ui);
                            if show_meta {
                                ui.label(RichText::new(&meta_label).size(TEXT).color(colors.muted))
                                    .on_hover_text(if info.image.is_some() {
                                        "Image dimensions, file size and format"
                                    } else {
                                        info.eol
                                            .map(|eol| eol.describe())
                                            .unwrap_or("No document is open")
                                    });
                            }
                            if let Some(label) = &position_label
                                && super::widgets::status_item(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(label).size(TEXT).color(colors.muted),
                                        )
                                        .sense(egui::Sense::click()),
                                    )
                                })
                                .on_hover_text("Go to Line…")
                                .clicked()
                            {
                                self.command(Command::GoToLine);
                            }
                            if show_server && let Some((label, tooltip, is_error)) = &lsp {
                                let response = super::widgets::status_item(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(label).size(TEXT).color(colors.muted),
                                        )
                                        .sense(egui::Sense::click()),
                                    )
                                })
                                .on_hover_text(tooltip);
                                if response.clicked() && *is_error {
                                    self.view.language_server_details_open = true;
                                }
                            }
                        });
                    });
                });
            });
    }

    /// Changed files across every loaded repository.
    pub(super) fn source_change_count(&self) -> usize {
        let source = &self.view.source_control;
        if source.repositories.is_empty() {
            source.snapshot.as_ref().map_or(0, |s| s.changes.len())
        } else {
            source.repositories.iter().map(|s| s.changes.len()).sum()
        }
    }

    pub(super) fn status_diagnostic_counts(&self) -> (usize, usize) {
        use lumen_language_services::diagnostics::DiagnosticSeverity::{Error, Warning};
        let count = |severity| {
            self.view
                .language_server_diagnostics
                .values()
                .flatten()
                .filter(|diagnostic| diagnostic.severity == severity)
                .count()
        };
        (count(Error), count(Warning))
    }

    fn status_document_info(&self) -> StatusDocumentInfo {
        let Some(file) = self.active() else {
            return StatusDocumentInfo {
                language: "Plain Text".into(),
                ..Default::default()
            };
        };
        if let Some(load) = &file.image {
            use crate::model::image_asset::{ImageLoad, summary};
            return StatusDocumentInfo {
                image: Some(match load {
                    ImageLoad::Loading => "Loading image…".into(),
                    ImageLoad::Ready(image) => summary(image),
                    ImageLoad::Failed(_) => "Unreadable image".into(),
                }),
                ..Default::default()
            };
        }
        let (position, selected, cursors) = file
            .editing
            .as_ref()
            .map(|buffer| {
                let selections = buffer.selections().selections();
                let primary = &selections[buffer.selections().primary_index()];
                let range = primary.range();
                let selected = file
                    .text
                    .get(range.clone())
                    .map_or(0, |text| text.chars().count());
                let cursors = if selections.len() > 1 {
                    let noun = if selections
                        .iter()
                        .any(|selection| !selection.range().is_empty())
                    {
                        "selections"
                    } else {
                        "cursors"
                    };
                    format!("{} {noun}   ", selections.len())
                } else {
                    String::new()
                };
                (
                    Some(crate::model::status_info::line_column(
                        &file.text,
                        primary.head,
                    )),
                    selected,
                    cursors,
                )
            })
            .unwrap_or((None, 0, String::new()));
        StatusDocumentInfo {
            language: file.language.as_str().to_owned(),
            eol: Some(crate::model::status_info::detect_line_ending(&file.text)),
            position,
            selected,
            cursors,
            image: None,
        }
    }
}

/// Error and warning counts; each takes its color only when there is something
/// to report.
fn problem_counts(
    colors: &super::theme::Palette,
    errors: usize,
    warnings: usize,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    for (index, (glyph, count, color)) in [
        (icon::ERROR, errors, colors.error),
        (icon::WARNING, warnings, colors.warning),
    ]
    .into_iter()
    .enumerate()
    {
        job.append(
            &format!("{glyph} {count}"),
            if index == 0 { 0.0 } else { 8.0 },
            egui::TextFormat {
                font_id: egui::FontId::proportional(TEXT),
                color: if count > 0 { color } else { colors.muted },
                ..Default::default()
            },
        );
    }
    job
}

#[derive(Default)]
struct StatusDocumentInfo {
    language: String,
    eol: Option<crate::model::status_info::LineEnding>,
    position: Option<(usize, usize)>,
    selected: usize,
    cursors: String,
    /// Dimensions, size and format when the active tab is an image.
    image: Option<String>,
}

/// Label, tooltip and whether a click opens the failure details.
fn lsp_label(status: &LanguageServerStatus) -> (String, String, bool) {
    match status {
        LanguageServerStatus::Starting(name) => (
            format!("LSP: {name} starting"),
            "Language server is initializing".into(),
            false,
        ),
        LanguageServerStatus::Ready(name) => (
            format!("LSP: {name}"),
            "Language server is ready".into(),
            false,
        ),
        LanguageServerStatus::Available(name) => (
            format!("LSP: {name}"),
            "Language server available".into(),
            false,
        ),
        LanguageServerStatus::Missing(name) => (
            format!("LSP: {name} missing"),
            "Language server is not installed; editing and parser highlighting remain available"
                .into(),
            false,
        ),
        LanguageServerStatus::Error(_) => (
            "LSP: unavailable".into(),
            "Language server failed. Click to view and copy details.".into(),
            true,
        ),
    }
}

#[cfg(test)]
mod tests {
    use crate::app::LumenApp;
    use eframe::egui;

    /// Every text drawn by the status bar with its horizontal extent.
    fn status_texts(app: &mut LumenApp, width: f32) -> Vec<(String, f32, f32)> {
        let ctx = egui::Context::default();
        crate::ui::theme::configure_ui(&ctx);
        let mut last = None;
        for _ in 0..3 {
            last = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 400.0),
                    )),
                    ..Default::default()
                },
                |ctx| app.render_component(ctx, |workbench| workbench.status_bar(ctx)),
            ));
        }
        last.unwrap()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.job.text.clone(),
                    // Right-aligned labels anchor at their right edge.
                    text.pos.x + text.galley.rect.min.x,
                    text.pos.x + text.galley.rect.max.x,
                )),
                _ => None,
            })
            .collect()
    }

    fn app_with(text: &str) -> LumenApp {
        let mut app = LumenApp::default();
        app.editor.new_file();
        app.editor.files[0].text = text.into();
        app
    }

    fn meta(texts: &[(String, f32, f32)]) -> String {
        texts
            .iter()
            .find(|(text, ..)| text.contains("UTF-8"))
            .map(|(text, ..)| text.clone())
            .unwrap_or_default()
    }

    #[test]
    fn line_ending_comes_from_the_document_not_a_constant() {
        for (text, expected) in [
            ("a\nb\n", "LF"),
            ("a\r\nb\r\n", "CRLF"),
            ("a\r\nb\n", "Mixed EOL"),
            ("single line", "No EOL"),
        ] {
            let mut app = app_with(text);
            let shown = meta(&status_texts(&mut app, 1000.0));
            assert!(shown.ends_with(expected), "{text:?} showed {shown:?}");
        }
    }

    #[test]
    fn without_a_document_no_encoding_or_ending_is_claimed() {
        let mut app = LumenApp::default();
        let texts = status_texts(&mut app, 1000.0);
        assert!(texts.iter().all(|(text, ..)| !text.contains("LF")));
        assert!(texts.iter().all(|(text, ..)| !text.starts_with("Line ")));
    }

    #[test]
    fn a_long_message_cannot_push_the_right_hand_facts_offscreen() {
        let mut app = app_with("a\nb\n");
        app.view.status = "x".repeat(600);
        for width in [600.0, 1000.0] {
            let texts = status_texts(&mut app, width);
            let (shown, _, right) = texts
                .iter()
                .find(|(text, ..)| text.contains("UTF-8"))
                .expect("meta label");
            assert!(*right <= width + 0.5, "{shown:?} ends at {right} > {width}");
        }
    }

    #[test]
    fn narrow_status_bars_drop_language_facts_but_keep_the_cursor_position() {
        let mut app = app_with("a\nb\n");
        // The cursor position comes from the shared editing buffer.
        app.editor.files[0].enable_shared_editing();
        let wide = status_texts(&mut app, 1000.0);
        assert!(wide.iter().any(|(text, ..)| text.starts_with("Line ")));
        assert!(wide.iter().any(|(text, ..)| text.contains("UTF-8")));
        let narrow = status_texts(&mut app, 240.0);
        assert!(
            narrow.iter().any(|(text, ..)| text.starts_with("Line ")),
            "position stays: {narrow:?}"
        );
        assert!(
            narrow.iter().all(|(text, ..)| !text.contains("UTF-8")),
            "language and line-ending facts go first"
        );
        for (text, _, right) in &narrow {
            assert!(*right <= 240.5, "{text:?} ends at {right}");
        }
    }

    #[test]
    fn a_running_git_operation_names_itself_in_the_status_bar() {
        use crate::app::view_state::GitOp;
        let ctx = egui::Context::default();
        crate::ui::theme::configure_ui(&ctx);
        let mut app = crate::app::LumenApp::default();
        app.view.status = "Ready".into();
        let run = |app: &mut crate::app::LumenApp| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 400.0),
                    )),
                    ..Default::default()
                },
                |ctx| app.render_component(ctx, |workbench| workbench.status_bar(ctx)),
            )
        };
        let text = |output: &egui::FullOutput| {
            output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.job.text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("|")
        };
        assert!(!text(&run(&mut app)).contains("Pushing"));
        app.view.source_control.loading = true;
        app.view.source_control.active_op = Some(GitOp::Push);
        assert!(text(&run(&mut app)).contains("Pushing…"));
        app.view.source_control.loading = false;
        assert!(
            !text(&run(&mut app)).contains("Pushing"),
            "cleared when the job ends"
        );
    }
}
