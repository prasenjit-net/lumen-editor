//! Compact Quick Open and Go to Line overlays.
use super::{
    Workbench,
    match_highlight::{append_highlighted, match_color},
};
use crate::{
    app::{
        command::Command,
        view_state::{NavigationMode, NavigationView},
    },
    icon,
};
use eframe::egui::{self, RichText, TextEdit, Vec2};

impl Workbench<'_> {
    pub(crate) fn navigation_palette(&mut self, ctx: &egui::Context) {
        let colors = crate::ui::theme::palette(&ctx.style().visuals);
        let Some(mode) = self.view.navigation.mode else {
            return;
        };
        let root = self.editor.workspace.as_deref();
        let document = self.editor.active().map(|file| file.id);
        let width = (ctx.content_rect().width() - 24.0).clamp(240.0, 560.0);
        let mut open = true;
        let mut action = None;
        egui::Window::new(match mode {
            NavigationMode::QuickOpen => "Go to File",
            NavigationMode::GoToLine => "Go to Line/Column",
            NavigationMode::RecentFolders => "Open Recent Folder",
        })
            .open(&mut open)
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .default_width(width)
            .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 48.0))
            .frame(
                super::widgets::floating_frame(ctx),
            )
            .show(ctx, |ui| {
                ui.set_width(width - 16.0);
                let nav = &mut self.view.navigation;
                if ui.input_mut(|input| {
                    input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                }) {
                    nav.mode = None;
                    return;
                }
                let mut selection_moved = false;
                let folders = matching_folders(&nav.recent_folders, &nav.query);
                if mode != NavigationMode::GoToLine {
                    let count = match mode {
                        NavigationMode::RecentFolders => folders.len(),
                        _ => nav.matches.len(),
                    };
                    if ui.input_mut(|input| {
                        input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                    }) {
                        nav.selected = (nav.selected + 1).min(count.saturating_sub(1));
                        selection_moved = true;
                    }
                    if ui.input_mut(|input| {
                        input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                    }) {
                        nav.selected = nav.selected.saturating_sub(1);
                        selection_moved = true;
                    }
                }
                let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
                let response = ui.add(
                    TextEdit::singleline(&mut nav.query)
                        .id(egui::Id::new("navigation_query"))
                        .hint_text(match mode {
                            NavigationMode::QuickOpen => "Search files by name or path",
                            NavigationMode::GoToLine => "Line[:Column]",
                            NavigationMode::RecentFolders => "Filter recent folders",
                        })
                        .desired_width(f32::INFINITY),
                );
                if nav.focus {
                    response.request_focus();
                    nav.focus = false;
                }
                if response.changed() {
                    nav.selected = 0;
                    nav.error = None;
                }
                match mode {
                    NavigationMode::QuickOpen => {
                        action = show_quick_results(ui, nav, root, enter, selection_moved);
                    }
                    NavigationMode::RecentFolders => {
                        action = show_folder_results(ui, nav, &folders, enter, selection_moved);
                    }
                    NavigationMode::GoToLine => {
                        ui.label(
                            RichText::new("Line and column are 1-based; out-of-range values stop at the document end.")
                                .size(crate::ui::theme::META_SIZE)
                                .color(colors.muted),
                        );
                        if enter {
                            if let Some(document) = document {
                                action = Some(Command::NavigateTo(document, nav.query.clone()));
                            } else {
                                nav.mode = None;
                            }
                        }
                    }
                }
                if let Some(error) = &nav.error {
                    ui.label(RichText::new(error).color(colors.error));
                }
            });
        if !open {
            self.view.navigation.mode = None;
        }
        if self.view.navigation.mode.is_none() && self.editor.active().is_some() {
            self.view.focus_editor = true;
        }
        if let Some(action) = action {
            self.command(action);
        }
    }
}

fn show_quick_results(
    ui: &mut egui::Ui,
    nav: &mut NavigationView,
    root: Option<&std::path::Path>,
    enter: bool,
    selection_moved: bool,
) -> Option<Command> {
    let colors = crate::ui::theme::palette(ui.visuals());
    nav.refresh(root);
    let mut action = nav
        .matches
        .get(nav.selected)
        .cloned()
        .filter(|_| enter)
        .map(Command::OpenQuickPath);
    ui.add_space(4.0);
    let hint = if root.is_none() {
        "Open a folder to search workspace files; recent files are shown below"
    } else if nav.running {
        "Indexing workspace…"
    } else if nav.limited {
        "Showing the first 100,000 indexed files"
    } else {
        "Recent files and workspace matches"
    };
    ui.label(
        RichText::new(hint)
            .size(crate::ui::theme::META_SIZE)
            .color(colors.muted),
    );
    if nav.errors > 0 {
        ui.label(
            RichText::new(format!("{} paths could not be indexed", nav.errors))
                .size(crate::ui::theme::META_SIZE)
                .color(colors.muted),
        );
    }
    if let Some(warning) = &nav.recent_warning {
        ui.label(
            RichText::new(warning)
                .size(crate::ui::theme::META_SIZE)
                .color(colors.muted),
        );
    }
    egui::ScrollArea::vertical()
        .max_height(330.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for (index, path) in nav.matches.iter().enumerate() {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy())
                    .unwrap_or_default();
                let relative = root
                    .and_then(|root| path.strip_prefix(root).ok())
                    .unwrap_or(path);
                let directory = relative
                    .parent()
                    .map(|parent| parent.display().to_string())
                    .unwrap_or_default();
                let job = result_job(ui, icon::FILE, &name, &directory, &nav.query);
                let row = quick_result_row(ui, job, index == nav.selected);
                if index == nav.selected && selection_moved {
                    row.scroll_to_me(Some(egui::Align::Center));
                }
                if row.on_hover_text(path.display().to_string()).clicked() {
                    action = Some(Command::OpenQuickPath(path.clone()));
                }
            }
        });
    if nav.matches.is_empty() && !nav.running {
        ui.label(RichText::new("No matching files").color(colors.muted));
    }
    action
}

/// Recent folders matching every word of `query` (case-insensitive), in
/// most-recent-first order.
fn matching_folders(folders: &[std::path::PathBuf], query: &str) -> Vec<std::path::PathBuf> {
    let query = query.to_lowercase();
    folders
        .iter()
        .filter(|folder| {
            let text = folder.to_string_lossy().to_lowercase();
            query.split_whitespace().all(|word| text.contains(word))
        })
        .cloned()
        .collect()
}

fn show_folder_results(
    ui: &mut egui::Ui,
    nav: &mut NavigationView,
    folders: &[std::path::PathBuf],
    enter: bool,
    selection_moved: bool,
) -> Option<Command> {
    let colors = crate::ui::theme::palette(ui.visuals());
    nav.selected = nav.selected.min(folders.len().saturating_sub(1));
    let mut action = folders
        .get(nav.selected)
        .cloned()
        .filter(|_| enter)
        .map(Command::OpenRecentFolder);
    ui.add_space(4.0);
    if let Some(warning) = &nav.recent_warning {
        ui.label(
            RichText::new(warning)
                .size(crate::ui::theme::META_SIZE)
                .color(colors.muted),
        );
    }
    egui::ScrollArea::vertical()
        .max_height(330.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for (index, folder) in folders.iter().enumerate() {
                let name = folder
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| folder.display().to_string());
                let parent = folder
                    .parent()
                    .map(|parent| parent.display().to_string())
                    .unwrap_or_default();
                let job = result_job(ui, icon::FOLDER, &name, &parent, &nav.query);
                let row = quick_result_row(ui, job, index == nav.selected);
                if index == nav.selected && selection_moved {
                    row.scroll_to_me(Some(egui::Align::Center));
                }
                if row.on_hover_text(folder.display().to_string()).clicked() {
                    action = Some(Command::OpenRecentFolder(folder.clone()));
                }
            }
        });
    if folders.is_empty() {
        ui.label(
            RichText::new(if nav.recent_folders.is_empty() {
                "No recently opened folders"
            } else {
                "No matching folders"
            })
            .color(colors.muted),
        );
    }
    action
}

/// Icon, name with matched characters colored, then the muted containing folder.
fn result_job(
    ui: &egui::Ui,
    glyph: &str,
    name: &str,
    directory: &str,
    query: &str,
) -> egui::text::LayoutJob {
    let colors = crate::ui::theme::palette(ui.visuals());
    let font = egui::TextStyle::Button.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    let plain = |job: &mut egui::text::LayoutJob, text: &str, color, leading| {
        job.append(
            text,
            leading,
            egui::text::TextFormat {
                font_id: font.clone(),
                color,
                ..Default::default()
            },
        );
    };
    plain(&mut job, glyph, colors.muted, 0.0);
    job.append("", 6.0, Default::default());
    append_highlighted(
        &mut job,
        name,
        query,
        font.clone(),
        colors.text,
        match_color(ui.ctx()),
    );
    if !directory.is_empty() {
        plain(&mut job, directory, colors.muted, 12.0);
    }
    job
}

fn quick_result_row(
    ui: &mut egui::Ui,
    label: egui::text::LayoutJob,
    selected: bool,
) -> egui::Response {
    let size = [ui.available_width(), 26.0];
    super::widgets::with_row_selection(ui, |ui| {
        ui.add_sized(
            size,
            egui::Button::new((label, egui::Atom::grow()))
                .selected(selected)
                .frame_when_inactive(selected)
                .truncate(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::LumenApp, ui::theme::configure_ui};

    fn text_position(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<egui::Pos2> {
        fn find(shape: &egui::Shape, needle: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(text) if text.galley.text().contains(needle) => Some(text.pos),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, needle)),
                _ => None,
            }
        }
        shapes.iter().find_map(|shape| find(&shape.shape, needle))
    }

    #[test]
    fn quick_open_result_text_starts_at_left_edge_of_full_width_row() {
        for width in [320.0, 900.0] {
            let ctx = egui::Context::default();
            configure_ui(&ctx);
            let mut row_rect = egui::Rect::NOTHING;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 200.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        row_rect = quick_result_row(
                            ui,
                            egui::text::LayoutJob::simple_singleline(
                                "sample.rs".into(),
                                egui::FontId::proportional(12.5),
                                egui::Color32::WHITE,
                            ),
                            true,
                        )
                        .rect;
                    });
                },
            );
            let text = text_position(&output.shapes, "sample.rs").expect("result text painted");
            assert!(row_rect.width() > width - 20.0);
            assert!(text.x >= row_rect.left());
            assert!(text.x < row_rect.left() + 16.0);
        }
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
            |ctx| app.render_component(ctx, |workbench| workbench.navigation_palette(ctx)),
        )
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn quick_open_keyboard_activates_selected_file_at_narrow_and_wide_widths() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("first.rs");
        let second = temp.path().join("second.rs");
        std::fs::write(&first, "first").unwrap();
        std::fs::write(&second, "second").unwrap();
        for width in [320.0, 900.0] {
            let mut app = LumenApp::default();
            app.view.navigation.mode = Some(NavigationMode::QuickOpen);
            app.view.navigation.focus = true;
            app.view.navigation.recent = vec![first.clone(), second.clone()];
            let ctx = egui::Context::default();
            configure_ui(&ctx);
            frame(&mut app, &ctx, width, vec![]);
            let output = frame(&mut app, &ctx, width, vec![]);
            assert!(app.view.navigation.matches.contains(&first));
            assert!(!output.shapes.is_empty());
            frame(&mut app, &ctx, width, vec![key(egui::Key::ArrowDown)]);
            frame(&mut app, &ctx, width, vec![key(egui::Key::Enter)]);
            assert_eq!(
                app.editor.active().and_then(|file| file.path.as_ref()),
                Some(&second)
            );
            assert_eq!(app.view.navigation.mode, None);
        }
    }

    #[test]
    fn go_to_line_input_submits_without_editing_document() {
        let mut app = LumenApp::default();
        app.editor.new_file();
        app.editor.files[0].text = "first\nsecond".into();
        let document = app.editor.files[0].id;
        app.view.navigation.mode = Some(NavigationMode::GoToLine);
        app.view.navigation.focus = true;
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        frame(&mut app, &ctx, 400.0, vec![]);
        frame(&mut app, &ctx, 400.0, vec![]);
        frame(&mut app, &ctx, 400.0, vec![egui::Event::Text("2:2".into())]);
        frame(&mut app, &ctx, 400.0, vec![key(egui::Key::Enter)]);
        assert_eq!(app.view.pending_goto, Some((document, "first\ns".len())));
        assert_eq!(app.editor.files[0].text, "first\nsecond");
        assert_eq!(app.view.navigation.mode, None);
    }

    #[test]
    fn escape_cancels_navigation_and_returns_focus_to_editor() {
        let mut app = LumenApp::default();
        app.editor.new_file();
        app.view.navigation.mode = Some(NavigationMode::QuickOpen);
        app.view.navigation.focus = true;
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        frame(&mut app, &ctx, 400.0, vec![]);
        frame(&mut app, &ctx, 400.0, vec![]);
        frame(&mut app, &ctx, 400.0, vec![key(egui::Key::Escape)]);
        assert_eq!(app.view.navigation.mode, None);
        assert!(app.view.focus_editor);
        assert_eq!(app.editor.files.len(), 1);
        assert!(!app.editor.files[0].dirty);
    }

    fn folder_app(names: &[&std::path::Path]) -> (LumenApp, egui::Context) {
        let mut app = LumenApp::default();
        app.view.navigation.recent_folders = names.iter().map(|p| p.to_path_buf()).collect();
        app.open_recent_folder_picker();
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        for _ in 0..3 {
            frame(&mut app, &ctx, 700.0, vec![]);
        }
        (app, ctx)
    }

    #[test]
    fn recent_folder_filter_matches_every_word_case_insensitively() {
        let folders: Vec<std::path::PathBuf> = ["/work/Alpha", "/work/beta", "/home/alpha-two"]
            .iter()
            .map(std::path::PathBuf::from)
            .collect();
        assert_eq!(matching_folders(&folders, "").len(), 3);
        assert_eq!(matching_folders(&folders, "ALPHA").len(), 2);
        assert_eq!(
            matching_folders(&folders, "work alpha"),
            [folders[0].clone()]
        );
        assert!(matching_folders(&folders, "zzz").is_empty());
    }

    #[test]
    fn recent_folder_picker_arrows_select_and_enter_opens_the_chosen_folder() {
        let temp = tempfile::tempdir().unwrap();
        let (first, second) = (temp.path().join("first"), temp.path().join("second"));
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let (mut app, ctx) = folder_app(&[&first, &second]);
        assert_eq!(
            app.view.navigation.mode,
            Some(NavigationMode::RecentFolders)
        );
        frame(&mut app, &ctx, 700.0, vec![key(egui::Key::ArrowDown)]);
        assert_eq!(app.view.navigation.selected, 1);
        frame(&mut app, &ctx, 700.0, vec![key(egui::Key::Enter)]);
        assert_eq!(app.editor.workspace.as_deref(), Some(second.as_path()));
        assert_eq!(
            app.view.navigation.mode, None,
            "picker closes after choosing"
        );
    }

    #[test]
    fn recent_folder_picker_escape_closes_without_changing_anything_and_empty_says_so() {
        let temp = tempfile::tempdir().unwrap();
        let (mut app, ctx) = folder_app(&[temp.path()]);
        frame(&mut app, &ctx, 700.0, vec![key(egui::Key::Escape)]);
        assert_eq!(app.view.navigation.mode, None);
        assert!(app.editor.workspace.is_none());

        let (mut empty, ctx) = folder_app(&[]);
        let output = frame(&mut empty, &ctx, 700.0, vec![]);
        assert!(text_position(&output.shapes, "No recently opened folders").is_some());
    }

    #[test]
    fn the_command_palette_offers_the_picker_and_only_enables_clear_when_there_is_history() {
        let mut app = LumenApp::default();
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        let mut reason = None;
        app.render_component(&ctx, |workbench| {
            reason = workbench.palette_disabled_reason(&Command::ClearRecentHistory);
        });
        assert_eq!(reason, Some("There is no history to clear"));
        app.view.navigation.recent_folders = vec!["/x".into()];
        app.render_component(&ctx, |workbench| {
            reason = workbench.palette_disabled_reason(&Command::ClearRecentHistory);
        });
        assert_eq!(reason, None);
        app.execute(Command::ShowRecentFolders, &ctx);
        assert_eq!(
            app.view.navigation.mode,
            Some(NavigationMode::RecentFolders)
        );
    }
}
