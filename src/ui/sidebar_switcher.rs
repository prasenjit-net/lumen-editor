//! The row of views across the top of the sidebar: Files, Search, Changes and
//! Tasks. The current one is spelled out; the others are icons.
use super::Workbench;
use super::widgets;
use crate::app::command::Command;
use crate::app::view_state::Activity;
use crate::icon;
use eframe::egui::{self, FontId, Vec2};

const HEIGHT: f32 = 32.0;
const INSET: f32 = 7.0;
const GAP: f32 = 2.0;
/// Width of a view shown as an icon, and what its change count adds.
const ICON_WIDTH: f32 = 34.0;
const COUNT_WIDTH: f32 = 22.0;

impl Workbench<'_> {
    pub(super) fn sidebar_switcher(&mut self, ui: &mut egui::Ui) {
        let colors = super::theme::palette(ui.visuals());
        let changes = self.source_change_count();
        let views = [
            (Activity::Explorer, icon::FILES),
            (Activity::Search, icon::MAGNIFYING_GLASS),
            (Activity::SourceControl, icon::GIT_BRANCH),
            (Activity::RunDebug, icon::CHECKLIST),
        ];
        let count_of = |activity| {
            if activity == Activity::SourceControl {
                changes
            } else {
                0
            }
        };
        let icon_width = |activity| {
            ICON_WIDTH
                + if count_of(activity) > 0 {
                    COUNT_WIDTH
                } else {
                    0.0
                }
        };
        let current = self.view.activity;
        let (strip, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), HEIGHT + INSET),
            egui::Sense::hover(),
        );
        let others: f32 = views
            .iter()
            .filter(|(activity, _)| *activity != current)
            .map(|(activity, _)| icon_width(*activity) + GAP)
            .sum();
        let current_width = (strip.width() - 2.0 * INSET - others).max(ICON_WIDTH);
        let mut left = strip.left() + INSET;
        for (activity, glyph) in views {
            let selected = activity == current;
            let width = if selected {
                current_width
            } else {
                icon_width(activity)
            };
            let rect = egui::Rect::from_min_size(
                egui::pos2(left, strip.top() + INSET),
                Vec2::new(width, HEIGHT),
            );
            left = rect.right() + GAP;
            let count = count_of(activity);
            let name = if count > 0 {
                let noun = if count == 1 { "change" } else { "changes" };
                format!("{}, {count} {noun}", activity.title())
            } else {
                activity.title().to_owned()
            };
            let response = widgets::tool_button(ui, false, 0.0, |ui| {
                if selected {
                    ui.painter()
                        .rect_filled(rect, super::theme::CONTROL_RADIUS, colors.raise);
                }
                ui.interact(
                    rect,
                    ui.id().with(("sidebar_view", activity.title())),
                    egui::Sense::click(),
                )
            });
            if selected && std::mem::take(&mut self.view.focus_sidebar_tab) {
                response.request_focus();
            }
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, &name)
            });
            self.switcher_label(ui, rect, glyph, activity, selected, count);
            let response = if selected {
                response
            } else {
                response.on_hover_text(&name)
            };
            if response.clicked() && !selected {
                self.command(Command::ActivateActivity(activity));
            }
        }
    }

    /// Icon, name when selected, and change count, centred together in `rect`.
    fn switcher_label(
        &self,
        ui: &egui::Ui,
        rect: egui::Rect,
        glyph: &str,
        activity: Activity,
        selected: bool,
        count: usize,
    ) {
        const ICON: f32 = 16.0;
        const SPACE: f32 = 7.0;
        let colors = super::theme::palette(ui.visuals());
        let ink = if selected { colors.text } else { colors.muted };
        let badge = if count > 0 { COUNT_WIDTH } else { 0.0 };
        let name = selected.then(|| {
            widgets::fit_galley(
                ui,
                activity.title(),
                super::theme::medium(ui.ctx(), 13.0),
                ink,
                rect.width() - ICON - badge - SPACE - 12.0,
            )
        });
        let name_width = name.as_ref().map_or(0.0, |galley| galley.size().x + SPACE);
        let mut x = rect.center().x - (ICON + name_width + badge) / 2.0;
        let middle = rect.center().y;
        ui.painter().text(
            egui::pos2(x + ICON / 2.0, middle),
            egui::Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(ICON),
            ink,
        );
        x += ICON;
        if let Some(name) = name {
            let size = name.size();
            ui.painter()
                .galley(egui::pos2(x + SPACE, middle - size.y / 2.0), name, ink);
            x += SPACE + size.x;
        }
        widgets::count_badge(
            ui,
            egui::pos2(x + 5.0 + COUNT_WIDTH / 2.0, middle),
            count,
            colors.over,
            colors.text,
        );
        if selected {
            widgets::lamp_underline(ui, rect.center().x, rect.bottom() - 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{LumenApp, view_state::ExplorerEdit};

    fn frame(
        app: &mut LumenApp,
        ctx: &egui::Context,
        width: f32,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 600.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                app.render_component(ctx, |workbench| {
                    egui::SidePanel::left("explorer")
                        .exact_width(240.0)
                        .show(ctx, |ui| workbench.sidebar_switcher(ui));
                });
            },
        )
    }

    fn click(app: &mut LumenApp, ctx: &egui::Context, width: f32, glyph: &str) {
        let output = frame(app, ctx, width, vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == glyph => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()).center())
                }
                _ => None,
            })
            .expect("activity icon is visible");
        for pressed in [true, false] {
            frame(
                app,
                ctx,
                width,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
    }

    /// Views carrying the lamp mark: exactly one, whatever is selected.
    fn lamp_marks(output: &egui::FullOutput) -> usize {
        let lamp = crate::ui::theme::Theme::Dark.palette().lamp_line;
        output
            .shapes
            .iter()
            .filter(|shape| matches!(&shape.shape, egui::Shape::Rect(rect) if rect.fill == lamp))
            .count()
    }

    #[test]
    fn switching_views_marks_one_and_never_loses_work() {
        for width in [300.0, 900.0, 1400.0] {
            let mut app = LumenApp::default();
            app.editor.new_file();
            app.editor.files[0].text = "unsaved work".into();
            app.editor.files[0].dirty = true;
            let document_id = app.editor.files[0].id;
            app.view.explorer_edit = Some(ExplorerEdit::new("/workspace".into()));
            app.view.explorer_edit.as_mut().unwrap().name = "draft.rs".into();
            app.view.expanded_dirs.insert("/workspace".into());
            let ctx = egui::Context::default();
            crate::ui::theme::configure_ui(&ctx);
            frame(&mut app, &ctx, width, vec![]);
            for (activity, glyph) in [
                (Activity::Explorer, icon::FILES),
                (Activity::Search, icon::MAGNIFYING_GLASS),
                (Activity::SourceControl, icon::GIT_BRANCH),
                (Activity::RunDebug, icon::CHECKLIST),
            ] {
                app.view.activity = if activity == Activity::Explorer {
                    Activity::Search
                } else {
                    Activity::Explorer
                };
                app.view.explorer_focused = true;
                click(&mut app, &ctx, width, glyph);
                assert_eq!(app.view.activity, activity);
                assert!(!app.view.explorer_focused);
                let output = frame(&mut app, &ctx, width, vec![]);
                assert_eq!(lamp_marks(&output), 1);
                assert!(texts(&output).iter().any(|text| text == activity.title()));
                // Choosing the current view again changes nothing.
                click(&mut app, &ctx, width, glyph);
                assert_eq!(app.view.activity, activity);
                assert!(app.view.sidebar_visible);
            }
            assert_eq!(app.editor.files[0].id, document_id);
            assert_eq!(app.editor.files[0].text, "unsaved work");
            assert!(app.editor.files[0].dirty);
            assert_eq!(app.view.explorer_edit.as_ref().unwrap().name, "draft.rs");
            assert!(
                app.view
                    .expanded_dirs
                    .contains(std::path::Path::new("/workspace"))
            );
        }
    }

    fn texts(output: &egui::FullOutput) -> Vec<String> {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.job.text.clone()),
                _ => None,
            })
            .collect()
    }

    fn snapshot_with(changes: usize) -> crate::services::source_control::GitSnapshot {
        use crate::services::source_control::{GitChange, GitSnapshot};
        GitSnapshot {
            branch: "main".into(),
            changes: (0..changes)
                .map(|n| GitChange::new(format!("f{n}.rs"), ' ', 'M'))
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn changes_shows_its_change_count_capped_at_ninety_nine_plus() {
        let ctx = egui::Context::default();
        crate::ui::theme::configure_ui(&ctx);
        let mut app = LumenApp::default();
        assert!(
            !texts(&frame(&mut app, &ctx, 900.0, vec![]))
                .iter()
                .any(|t| t == "2")
        );
        app.view.source_control.snapshot = Some(snapshot_with(2));
        assert!(
            texts(&frame(&mut app, &ctx, 900.0, vec![]))
                .iter()
                .any(|t| t == "2")
        );
        app.view.source_control.snapshot = Some(snapshot_with(150));
        assert!(
            texts(&frame(&mut app, &ctx, 900.0, vec![]))
                .iter()
                .any(|t| t == "99+")
        );
    }

    #[test]
    fn the_badge_count_is_part_of_the_accessible_name() {
        let ctx = egui::Context::default();
        crate::ui::theme::configure_ui(&ctx);
        ctx.enable_accesskit();
        let mut app = LumenApp::default();
        app.view.source_control.snapshot = Some(snapshot_with(1));
        let output = frame(&mut app, &ctx, 900.0, vec![]);
        let labels: Vec<String> = output
            .platform_output
            .accesskit_update
            .iter()
            .flat_map(|update| update.nodes.iter())
            .filter_map(|(_, node)| node.label().map(str::to_owned))
            .collect();
        assert!(
            labels.iter().any(|l| l == "Changes, 1 change"),
            "{labels:?}"
        );
    }
}
