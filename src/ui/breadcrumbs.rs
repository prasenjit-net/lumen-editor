//! Clickable path breadcrumbs above the editor text.
use super::{Workbench, widgets};
use crate::{
    app::command::Command,
    icon,
    model::{breadcrumbs, previewable::AlternateView},
};
use eframe::egui::{self, FontId, RichText};

const FONT_SIZE: f32 = 11.0;
const LEFT_INSET: f32 = 10.0;
/// Buttons at the row's right edge.
const ACTION: egui::Vec2 = egui::vec2(24.0, 22.0);
const ACTION_GLYPH: f32 = 13.0;
const RIGHT_INSET: f32 = 6.0;

/// One button at the end of the row.
struct Action {
    glyph: &'static str,
    name: String,
    on: bool,
    command: Command,
}

impl Workbench<'_> {
    /// Directories reveal themselves in the Explorer; the file opens the symbol
    /// picker when a language server can provide one. Leading segments collapse
    /// into an ellipsis before the file name ever truncates.
    pub(super) fn breadcrumb_bar(&mut self, ui: &mut egui::Ui, index: usize) {
        let colors = crate::ui::theme::palette(ui.visuals());
        let file = &self.editor.files[index];
        let actions = self.editor_actions(index);
        let crumbs = breadcrumbs::crumbs(
            self.editor.workspace.as_deref(),
            file.path.as_deref(),
            &file.name,
        );
        let font = FontId::proportional(FONT_SIZE);
        let measure = |ui: &egui::Ui, text: &str| {
            ui.fonts_mut(|fonts| {
                fonts
                    .layout_no_wrap(text.to_owned(), font.clone(), colors.text)
                    .size()
                    .x
            })
        };
        let padding = 2.0 * ui.spacing().button_padding.x;
        let widths: Vec<f32> = crumbs
            .iter()
            .map(|crumb| measure(ui, &crumb.label) + padding)
            .collect();
        let separator = measure(ui, icon::CARET_RIGHT) + 4.0;
        let ellipsis = measure(ui, "…") + padding;
        let start = breadcrumbs::visible_start(
            &widths,
            separator,
            ellipsis,
            (ui.available_width()
                - 2.0 * LEFT_INSET
                - RIGHT_INSET
                - actions.len() as f32 * ACTION.x)
                .max(0.0),
        );
        let symbols_reason = self.palette_disabled_reason(&Command::ShowDocumentSymbols);
        let mut command = None;
        ui.horizontal(|ui| {
            ui.set_min_height(ACTION.y);
            let row = ui.max_rect();
            let mut right = row.right() - RIGHT_INSET;
            for action in actions.into_iter().rev() {
                let slot =
                    egui::Rect::from_min_size(egui::pos2(right - ACTION.x, row.top()), ACTION);
                right = slot.left();
                if action_button(ui, slot, &action) {
                    command = Some(action.command);
                }
            }
            ui.set_max_width((right - row.left()).max(0.0));
            ui.add_space(LEFT_INSET);
            ui.spacing_mut().item_spacing.x = 2.0;
            let caret = |ui: &mut egui::Ui| {
                ui.label(
                    RichText::new(icon::CARET_RIGHT)
                        .size(FONT_SIZE)
                        .color(colors.muted),
                );
            };
            if start > 0 {
                let hidden: Vec<&str> = crumbs[..start]
                    .iter()
                    .map(|crumb| crumb.label.as_str())
                    .collect();
                ui.label(RichText::new("…").size(FONT_SIZE).color(colors.muted))
                    .on_hover_text(hidden.join(" › "));
                caret(ui);
            }
            for (position, crumb) in crumbs.iter().enumerate().skip(start) {
                if position > start {
                    caret(ui);
                }
                let last = position + 1 == crumbs.len();
                let text = RichText::new(&crumb.label).size(FONT_SIZE).color(if last {
                    colors.text
                } else {
                    colors.muted
                });
                if crumb.is_file {
                    let enabled = symbols_reason.is_none();
                    let response =
                        ui.add_enabled(enabled, egui::Button::new(text).frame(false).truncate());
                    let response = if enabled {
                        response.on_hover_text("Go to Symbol in Editor")
                    } else {
                        response.on_disabled_hover_text(crumb.path.as_ref().map_or_else(
                            || symbols_reason.unwrap_or_default().to_owned(),
                            |path| path.display().to_string(),
                        ))
                    };
                    if response.clicked() {
                        command = Some(Command::ShowDocumentSymbols);
                    }
                } else if let Some(path) = &crumb.path {
                    let response = ui
                        .add(egui::Button::new(text).frame(false))
                        .on_hover_text(format!("Reveal {} in Explorer", path.display()));
                    if response.clicked() {
                        command = Some(Command::RevealInExplorer(path.clone()));
                    }
                }
            }
        });
        if let Some(command) = command {
            self.command(command);
        }
    }

    /// Buttons for the document at `index`, left to right. The ones every text
    /// file has stay at the edge, so they never move between files.
    fn editor_actions(&self, index: usize) -> Vec<Action> {
        let file = &self.editor.files[index];
        let mut actions: Vec<_> = file
            .alternate_views()
            .into_iter()
            .map(|view| match view {
                AlternateView::Preview(_) => Action {
                    glyph: icon::PREVIEW,
                    name: with_shortcut("Open Preview", &Command::OpenActivePreview),
                    on: false,
                    command: Command::OpenPreview(file.id),
                },
                AlternateView::Visual(_) => Action {
                    glyph: icon::TABLE,
                    name: "Open Visual Editor".into(),
                    on: false,
                    command: Command::OpenVisualEditor(file.id),
                },
            })
            .collect();
        if file.is_image() {
            return actions;
        }
        if let Some(path) = &file.path
            && self
                .view
                .source_control
                .repositories
                .iter()
                .any(|repo| crate::app::agent_panel::changed_file_diff(repo, path).is_some())
        {
            actions.push(Action {
                glyph: icon::DIFF,
                name: "Show Changes".into(),
                on: false,
                command: Command::ShowFileChanges(path.clone()),
            });
        }
        actions.push(Action {
            glyph: icon::MAGNIFYING_GLASS,
            name: with_shortcut("Find in File", &Command::Find),
            on: self.view.find.get(&file.id).is_some_and(|find| find.open),
            command: Command::Find,
        });
        actions.push(Action {
            glyph: icon::SPOTLIGHT,
            name: with_shortcut("Spotlight Current Function", &Command::ToggleSpotlight),
            on: self.view.reading.spotlight,
            command: Command::ToggleSpotlight,
        });
        actions
    }
}

fn with_shortcut(name: &str, command: &Command) -> String {
    format!("{name} ({})", super::palette::command_shortcut(command))
}

fn action_button(ui: &mut egui::Ui, slot: egui::Rect, action: &Action) -> bool {
    let colors = crate::ui::theme::palette(ui.visuals());
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("editor-action", action.glyph))
            .max_rect(slot),
    );
    let response =
        widgets::tool_button(&mut child, action.on, 0.0, |ui| {
            ui.add_sized(
                slot.size(),
                egui::Button::new(RichText::new(action.glyph).size(ACTION_GLYPH).color(
                    if action.on {
                        colors.lamp_text
                    } else {
                        colors.muted
                    },
                ))
                .frame(false),
            )
        });
    widgets::named(response, true, &action.name)
        .on_hover_text(&action.name)
        .clicked()
}

#[cfg(test)]
mod tests {
    use crate::{app::LumenApp, app::view_state::ExplorerSelection, model::Document};
    use eframe::egui;
    use std::path::PathBuf;

    struct Fixture {
        app: LumenApp,
        ctx: egui::Context,
        root: PathBuf,
    }

    fn fixture(name: &str) -> Fixture {
        let root = std::env::temp_dir().join(format!("lumen-crumbs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src/ui")).unwrap();
        std::fs::write(root.join("src/ui/a.rs"), "fn a() {}\n").unwrap();
        let mut app = LumenApp::default();
        app.editor.workspace = Some(root.clone());
        app.editor.files.push(Document::from_path(
            root.join("src/ui/a.rs"),
            "fn a() {}\n".into(),
        ));
        app.editor.set_active_index(Some(0));
        let ctx = egui::Context::default();
        crate::ui::theme::configure_ui(&ctx);
        Fixture { app, ctx, root }
    }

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
            |ctx| app.render_component(ctx, |workbench| workbench.editor(ctx)),
        )
    }

    fn settle(f: &mut Fixture, width: f32) -> egui::FullOutput {
        let mut output = frame(&mut f.app, &f.ctx, width, vec![]);
        for _ in 0..3 {
            output = frame(&mut f.app, &f.ctx, width, vec![]);
        }
        output
    }

    fn text_rect(output: &egui::FullOutput, label: &str) -> Option<egui::Rect> {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == label => {
                Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
            }
            _ => None,
        })
    }

    #[test]
    fn the_header_shows_the_relative_path_and_a_directory_click_reveals_it() {
        let mut f = fixture("click");
        let output = settle(&mut f, 1000.0);
        for crumb in ["src", "ui", "a.rs"] {
            assert!(text_rect(&output, crumb).is_some(), "missing {crumb}");
        }
        let target = text_rect(&output, "ui").unwrap().center();
        for pressed in [true, false] {
            frame(
                &mut f.app,
                &f.ctx,
                1000.0,
                vec![
                    egui::Event::PointerMoved(target),
                    egui::Event::PointerButton {
                        pos: target,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert!(f.app.view.expanded_dirs.contains(&f.root.join("src")));
        assert!(f.app.view.expanded_dirs.contains(&f.root.join("src/ui")));
        assert!(matches!(
            &f.app.view.explorer_selection,
            Some(ExplorerSelection::Directory(path)) if path == &f.root.join("src/ui")
        ));
        assert_eq!(f.app.editor.files[0].text, "fn a() {}\n", "no edits");
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn the_buttons_keep_to_the_right_edge_and_spotlight_toggles() {
        let mut f = fixture("actions");
        for width in [220.0, 640.0, 1440.0] {
            let output = settle(&mut f, width);
            let spotlight = text_rect(&output, crate::icon::SPOTLIGHT).expect("spotlight");
            let find = text_rect(&output, crate::icon::MAGNIFYING_GLASS).expect("find");
            let file = text_rect(&output, "a.rs").expect("file name");
            assert!(width - spotlight.right() < 40.0, "{width}: {spotlight:?}");
            assert!(file.right() <= find.left() && find.right() <= spotlight.left());
            assert!(
                text_rect(&output, crate::icon::DIFF).is_none(),
                "nothing has changed"
            );
        }
        let output = settle(&mut f, 1440.0);
        let target = text_rect(&output, crate::icon::SPOTLIGHT).unwrap().center();
        for pressed in [true, false] {
            let events = vec![
                egui::Event::PointerMoved(target),
                egui::Event::PointerButton {
                    pos: target,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ];
            frame(&mut f.app, &f.ctx, 1440.0, events);
        }
        assert!(f.app.view.reading.spotlight);
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn narrow_headers_collapse_leading_segments_but_keep_the_file_name() {
        let mut f = fixture("narrow");
        let output = settle(&mut f, 150.0);
        assert!(text_rect(&output, "a.rs").is_some(), "file name stays");
        assert!(
            text_rect(&output, "…").is_some(),
            "leading segments collapse"
        );
        let file = text_rect(&output, "a.rs").unwrap();
        assert!(file.right() <= 150.0, "{file:?} escapes the pane");
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn untitled_documents_show_just_their_name() {
        let mut app = LumenApp::default();
        app.editor.new_file();
        let ctx = egui::Context::default();
        crate::ui::theme::configure_ui(&ctx);
        let mut output = frame(&mut app, &ctx, 800.0, vec![]);
        for _ in 0..3 {
            output = frame(&mut app, &ctx, 800.0, vec![]);
        }
        let name = app.editor.files[0].name.clone();
        assert!(text_rect(&output, &name).is_some());
        assert!(text_rect(&output, "…").is_none());
    }

    #[test]
    fn reveal_expands_ancestors_and_refuses_outside_paths() {
        let mut f = fixture("reveal");
        let file = f.root.join("src/ui/a.rs");
        f.app.reveal_in_explorer(file.clone());
        assert!(f.app.view.expanded_dirs.contains(&f.root.join("src/ui")));
        assert!(matches!(
            &f.app.view.explorer_selection,
            Some(ExplorerSelection::File(path)) if path == &file
        ));
        let before = f.app.view.expanded_dirs.clone();
        f.app.view.explorer_selection = None;
        f.app
            .reveal_in_explorer(std::env::temp_dir().join("elsewhere"));
        assert_eq!(f.app.view.expanded_dirs, before);
        assert!(f.app.view.explorer_selection.is_none());
        assert!(f.app.view.status.contains("outside"));
        f.app.editor.workspace = None;
        f.app.reveal_in_explorer(file);
        assert!(f.app.view.status.contains("Open a folder"));
        let _ = std::fs::remove_dir_all(&f.root);
    }

    #[test]
    fn welcome_offers_new_file_and_recent_files_that_fail_safely_when_missing() {
        let mut app = LumenApp::default();
        let missing = std::env::temp_dir().join("lumen-definitely-missing/recent.rs");
        app.view.navigation.recent = vec![missing.clone()];
        let ctx = egui::Context::default();
        crate::ui::theme::configure_ui(&ctx);
        let mut output = frame(&mut app, &ctx, 900.0, vec![]);
        for _ in 0..3 {
            output = frame(&mut app, &ctx, 900.0, vec![]);
        }
        assert!(text_rect(&output, "Recent files").is_some());
        let recent = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text.starts_with("recent.rs") => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
                }
                _ => None,
            })
            .expect("recent entry");
        let new_file = text_rect(
            &output,
            &format!("{}  New Text File", crate::icon::FILE_PLUS),
        )
        .expect("New Text File button");
        for target in [recent.center(), new_file.center()] {
            for pressed in [true, false] {
                frame(
                    &mut app,
                    &ctx,
                    900.0,
                    vec![
                        egui::Event::PointerMoved(target),
                        egui::Event::PointerButton {
                            pos: target,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
            if target == recent.center() {
                assert!(app.editor.files.is_empty(), "a missing file opens nothing");
                assert!(!app.view.status.is_empty());
            }
        }
        assert_eq!(
            app.editor.files.len(),
            1,
            "New Text File opened one untitled buffer"
        );
        assert!(app.editor.files[0].path.is_none());
    }

    fn click_at(app: &mut LumenApp, ctx: &egui::Context, target: egui::Pos2) {
        for pressed in [true, false] {
            frame(
                app,
                ctx,
                900.0,
                vec![
                    egui::Event::PointerMoved(target),
                    egui::Event::PointerButton {
                        pos: target,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
    }

    fn welcome(app: &mut LumenApp, ctx: &egui::Context) -> egui::FullOutput {
        let mut output = frame(app, ctx, 900.0, vec![]);
        for _ in 0..3 {
            output = frame(app, ctx, 900.0, vec![]);
        }
        output
    }

    fn entry(output: &egui::FullOutput, prefix: &str) -> egui::Rect {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text.starts_with(prefix) => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("no entry starting with {prefix:?}"))
    }

    #[test]
    fn welcome_lists_recent_folders_and_opening_one_makes_it_the_workspace() {
        let root =
            std::env::temp_dir().join(format!("lumen-welcome-folder-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut app = LumenApp::default();
        app.view.navigation.recent_folders = vec![root.clone()];
        let ctx = egui::Context::default();
        crate::ui::theme::configure_ui(&ctx);
        let output = welcome(&mut app, &ctx);
        assert!(text_rect(&output, "Recent folders").is_some());
        let name = root.file_name().unwrap().to_string_lossy().into_owned();
        click_at(&mut app, &ctx, entry(&output, &name).center());
        assert_eq!(app.editor.workspace.as_deref(), Some(root.as_path()));
        assert_eq!(app.view.navigation.recent_folders, vec![root.clone()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_recent_folder_is_pruned_without_touching_the_workspace() {
        let missing = std::env::temp_dir().join("lumen-no-such-folder/gone");
        let mut app = LumenApp::default();
        app.view.navigation.recent_folders = vec![missing];
        let ctx = egui::Context::default();
        crate::ui::theme::configure_ui(&ctx);
        let output = welcome(&mut app, &ctx);
        click_at(&mut app, &ctx, entry(&output, "gone").center());
        assert!(app.editor.workspace.is_none());
        assert!(app.view.navigation.recent_folders.is_empty());
        assert!(app.view.status.starts_with("Folder not found"));
    }
}
