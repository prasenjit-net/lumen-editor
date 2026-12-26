//! The command bar: one field for files, commands (`>`), symbols (`@`) and lines
//! (`:`). The recent folder picker shares its frame.
use super::{
    Workbench,
    match_highlight::{append_highlighted, match_color},
    palette::{command_shortcut, matching_with},
    widgets,
};
use crate::{
    app::{
        command::Command,
        navigation::parse_location,
        view_state::{BarScope, NavigationMode, NavigationView},
    },
    icon,
    model::DocumentId,
};
use eframe::egui::{self, RichText, TextEdit, Vec2};
use std::path::PathBuf;

const ROW_HEIGHT: f32 = 26.0;
/// With both kinds of result, how many of each are shown before the other files.
const FILES_FIRST: usize = 8;
const COMMANDS_FIRST: usize = 6;

/// One line of the result list.
enum Row {
    /// Names the rows after it; it cannot be selected.
    Heading(&'static str),
    File(PathBuf),
    Command {
        label: String,
        command: Command,
        disabled: Option<&'static str>,
    },
    /// Entry of the document's symbols.
    Symbol {
        index: usize,
        label: String,
    },
    Line {
        document: DocumentId,
        label: String,
        input: String,
    },
}

/// What the list shows, and what to say above or instead of it.
#[derive(Default)]
struct Results {
    rows: Vec<Row>,
    note: Option<String>,
}

impl Workbench<'_> {
    pub(crate) fn command_bar(&mut self, ctx: &egui::Context) {
        let Some(mode) = self.view.navigation.mode else {
            return;
        };
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.close_command_bar(ctx);
            return;
        }
        // Take the list keys before the text field can move its caret or lose focus.
        let (up, down, enter) = ctx.input_mut(|input| {
            let mut key = |key| input.consume_key(egui::Modifiers::NONE, key);
            (
                key(egui::Key::ArrowUp),
                key(egui::Key::ArrowDown),
                key(egui::Key::Enter),
            )
        });
        let window = ctx.content_rect();
        let width = (window.width() - 24.0).clamp(160.0, 620.0);
        let height = (window.height() - 150.0).clamp(44.0, 380.0);
        let mut chosen = None;
        egui::Window::new("Command Bar")
            // A quick input has no title strip: the hint in the field says what it is.
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            // Over the button of the top bar that opens it.
            .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 6.0))
            .frame(widgets::floating_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(width - 16.0);
                let navigation = &mut self.view.navigation;
                let field = ui.add(
                    TextEdit::singleline(&mut navigation.query)
                        .id(egui::Id::new("command_bar_query"))
                        .hint_text(match mode {
                            NavigationMode::CommandBar => "Search files and commands",
                            NavigationMode::RecentFolders => "Filter recent folders",
                        })
                        .margin(egui::Margin::symmetric(8, 5))
                        .desired_width(f32::INFINITY),
                );
                let opening = navigation.focus;
                if opening {
                    field.request_focus();
                    navigation.focus = false;
                    caret_to_end(ui.ctx(), field.id, &navigation.query);
                }
                if field.changed() {
                    navigation.selected = 0;
                    navigation.error = None;
                }
                let mut keys = ListKeys {
                    up,
                    down,
                    enter,
                    reveal: opening || field.changed() || up || down,
                    height,
                };
                match mode {
                    NavigationMode::CommandBar => {
                        let results = self.bar_results();
                        chosen = self.show_bar_results(ui, &results, &mut keys);
                    }
                    NavigationMode::RecentFolders => {
                        let navigation = &mut self.view.navigation;
                        let folders =
                            matching_folders(&navigation.recent_folders, &navigation.query);
                        keys.step(&mut navigation.selected, folders.len());
                        chosen =
                            show_folder_results(ui, navigation, &folders, keys.enter, keys.reveal);
                    }
                }
                if let Some(error) = &self.view.navigation.error {
                    let color = super::theme::palette(ui.visuals()).error;
                    ui.label(RichText::new(error).color(color));
                }
            });
        let Some(command) = chosen else {
            return;
        };
        // These report their own failures in the bar, so it stays until they succeed.
        if !matches!(
            command,
            Command::OpenQuickPath(_)
                | Command::OpenRecentFolder(_)
                | Command::NavigateTo(..)
                | Command::GoToSymbol(_)
        ) {
            self.close_command_bar(ctx);
        }
        self.command(command);
    }

    /// Close the bar and give the keyboard back to whoever had it.
    fn close_command_bar(&mut self, ctx: &egui::Context) {
        self.view.navigation.mode = None;
        self.view.navigation.symbols = None;
        if let Some(previous) = self.view.navigation.previous_focus.take() {
            ctx.memory_mut(|memory| memory.request_focus(previous));
        } else if self.editor.active().is_some() {
            self.view.focus_editor = true;
        }
    }

    fn bar_results(&mut self) -> Results {
        let query = self.view.navigation.query.clone();
        let (scope, term) = BarScope::parse(&query);
        match scope {
            BarScope::Everything => self.files_and_commands(term),
            BarScope::Commands => {
                let rows = self.command_rows(term);
                let note = rows
                    .is_empty()
                    .then(|| "No commands match your search".to_owned());
                Results { rows, note }
            }
            BarScope::Symbols => self.symbol_results(term),
            BarScope::Line => self.line_results(term),
        }
    }

    fn command_rows(&self, term: &str) -> Vec<Row> {
        matching_with(term, self.task_palette_entries())
            .into_iter()
            .map(|(label, command)| Row::Command {
                disabled: self.palette_disabled_reason(&command),
                label,
                command,
            })
            .collect()
    }

    /// A few of the best files and commands, then every other matching file. Files
    /// lead when a name contains what was typed; otherwise a command that does is
    /// likelier than a path with those letters scattered through it.
    fn files_and_commands(&mut self, term: &str) -> Results {
        let navigation = &mut self.view.navigation;
        navigation.refresh(self.editor.workspace.as_deref());
        let note = index_note(navigation, self.editor.workspace.is_some());
        let mut files = navigation.matches.clone();
        let mut commands = if term.is_empty() && !files.is_empty() {
            Vec::new()
        } else {
            self.command_rows(term)
        };
        let lower = term.to_lowercase();
        let named = files.iter().take(FILES_FIRST).any(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().to_lowercase().contains(&lower))
        });
        let rest = if commands.is_empty() {
            Vec::new()
        } else {
            files.split_off(files.len().min(FILES_FIRST))
        };
        if !files.is_empty() {
            commands.truncate(COMMANDS_FIRST);
        }
        let heading = if term.is_empty() {
            "Recent and project files"
        } else {
            "Files"
        };
        let files = section(heading, files.into_iter().map(Row::File).collect());
        let commands = section("Commands", commands);
        let (mut rows, second) = if named {
            (files, commands)
        } else {
            (commands, files)
        };
        rows.extend(second);
        rows.extend(section(
            "More files",
            rest.into_iter().map(Row::File).collect(),
        ));
        let note = note.or_else(|| {
            rows.is_empty()
                .then(|| "No files or commands match".to_owned())
        });
        Results { rows, note }
    }

    fn symbol_results(&self, term: &str) -> Results {
        let say = |note: &str| Results {
            rows: Vec::new(),
            note: Some(note.into()),
        };
        if self.active().is_none() || self.view.page_tab_active() {
            return say("Open a text document to list its symbols");
        }
        let entries = self
            .view
            .navigation
            .symbols
            .as_ref()
            .and_then(|symbols| symbols.entries.as_ref());
        let entries = match entries {
            None => return say("Asking the language server for symbols…"),
            Some(Err(reason)) => return say(reason),
            Some(Ok(entries)) if entries.is_empty() => return say("This document has no symbols"),
            Some(Ok(entries)) => entries,
        };
        let term = term.to_lowercase();
        let rows: Vec<Row> = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.label.to_lowercase().contains(&term))
            .map(|(index, entry)| Row::Symbol {
                index,
                label: entry.label.clone(),
            })
            .collect();
        let note = rows.is_empty().then(|| "No symbols match".to_owned());
        Results { rows, note }
    }

    fn line_results(&self, term: &str) -> Results {
        if let Some(reason) = self.palette_disabled_reason(&Command::GoToLine) {
            return Results {
                rows: Vec::new(),
                note: Some(reason.into()),
            };
        }
        let Some(document) = self.active().map(|file| file.id) else {
            return Results::default();
        };
        let label = match parse_location(term) {
            Ok((line, column)) if term.contains(':') => {
                format!("Go to line {line}, column {column}")
            }
            Ok((line, _)) => format!("Go to line {line}"),
            Err(reason) => {
                return Results {
                    rows: Vec::new(),
                    note: Some(reason.into()),
                };
            }
        };
        Results {
            rows: vec![Row::Line {
                document,
                label,
                input: term.into(),
            }],
            note: None,
        }
    }

    fn show_bar_results(
        &mut self,
        ui: &mut egui::Ui,
        results: &Results,
        keys: &mut ListKeys,
    ) -> Option<Command> {
        let colors = super::theme::palette(ui.visuals());
        let count = results
            .rows
            .iter()
            .filter(|row| !matches!(row, Row::Heading(_)))
            .count();
        keys.step(&mut self.view.navigation.selected, count);
        let selected = self.view.navigation.selected;
        let query = self.view.navigation.query.clone();
        let term = BarScope::parse(&query).1;
        ui.add_space(4.0);
        if let Some(note) = &results.note {
            small_note(ui, note);
        }
        let root = self.editor.workspace.clone();
        let mut chosen = None;
        egui::ScrollArea::vertical()
            .id_salt("command_bar_results")
            .max_height(keys.height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let mut position = 0;
                for row in &results.rows {
                    if let Row::Heading(text) = row {
                        widgets::menu_heading(ui, text);
                        continue;
                    }
                    let current = position == selected;
                    position += 1;
                    let (response, command, disabled) =
                        bar_row(ui, row, current, term, root.as_deref());
                    if current && keys.reveal {
                        response.scroll_to_me(None);
                    }
                    let picked = response.clicked() || (current && keys.enter);
                    if let Some(reason) = disabled {
                        response.on_disabled_hover_text(reason);
                        if current {
                            small_note(ui, reason);
                        }
                    } else if picked {
                        chosen = Some(command);
                    }
                }
            });
        if BarScope::parse(&query).0 == BarScope::Everything {
            ui.add_space(4.0);
            ui.label(
                RichText::new("Start with  >  for commands,  @  for symbols,  :  for a line")
                    .size(super::theme::META_SIZE)
                    .color(colors.muted),
            );
        }
        chosen
    }
}

/// What the keyboard asked of the list this frame.
struct ListKeys {
    up: bool,
    down: bool,
    enter: bool,
    /// Scroll the selected row into view.
    reveal: bool,
    height: f32,
}

impl ListKeys {
    fn step(&self, selected: &mut usize, count: usize) {
        if self.down {
            *selected += 1;
        }
        if self.up {
            *selected = selected.saturating_sub(1);
        }
        *selected = (*selected).min(count.saturating_sub(1));
    }
}

/// `rows` under a heading, or nothing at all.
fn section(heading: &'static str, rows: Vec<Row>) -> Vec<Row> {
    if rows.is_empty() {
        return rows;
    }
    std::iter::once(Row::Heading(heading)).chain(rows).collect()
}

/// Put the caret after a prefix the bar opened with, so typing continues it.
fn caret_to_end(ctx: &egui::Context, field: egui::Id, text: &str) {
    let mut state = egui::text_edit::TextEditState::load(ctx, field).unwrap_or_default();
    let end = egui::text::CCursor::new(text.chars().count());
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(end)));
    state.store(ctx, field);
}

fn small_note(ui: &mut egui::Ui, text: &str) {
    let color = super::theme::palette(ui.visuals()).muted;
    ui.label(
        RichText::new(text)
            .size(super::theme::META_SIZE)
            .color(color),
    );
}

/// Anything about the file list the reader should know.
fn index_note(navigation: &NavigationView, has_folder: bool) -> Option<String> {
    let mut notes = Vec::new();
    if !has_folder {
        notes.push("Open a folder to search its files; recent files are listed here".to_owned());
    } else if navigation.running {
        notes.push("Indexing the project…".to_owned());
    } else if navigation.limited {
        notes.push("Only the first 100,000 files are listed".to_owned());
    }
    if navigation.errors > 0 {
        notes.push(format!("{} paths could not be read", navigation.errors));
    }
    notes.extend(navigation.recent_warning.clone());
    (!notes.is_empty()).then(|| notes.join(" · "))
}

/// Draw one selectable row; also what choosing it does, and why it cannot be.
fn bar_row(
    ui: &mut egui::Ui,
    row: &Row,
    selected: bool,
    term: &str,
    root: Option<&std::path::Path>,
) -> (egui::Response, Command, Option<&'static str>) {
    match row {
        Row::Heading(_) => unreachable!("headings are drawn by the list"),
        Row::File(path) => {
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
            let job = result_job(ui, icon::FILE, &name, &directory, term);
            let response =
                quick_result_row(ui, job, selected).on_hover_text(path.display().to_string());
            (response, Command::OpenQuickPath(path.clone()), None)
        }
        Row::Command {
            label,
            command,
            disabled,
        } => {
            let mut job = egui::text::LayoutJob::default();
            append_highlighted(
                &mut job,
                label,
                term,
                egui::TextStyle::Button.resolve(ui.style()),
                super::theme::palette(ui.visuals()).text,
                match_color(ui.ctx()),
            );
            let size = Vec2::new(ui.available_width(), ROW_HEIGHT);
            let response = widgets::with_row_selection(ui, |ui| {
                ui.add_enabled(
                    disabled.is_none(),
                    egui::Button::new(job)
                        .selected(selected)
                        .frame_when_inactive(selected)
                        .shortcut_text(command_shortcut(command))
                        .truncate()
                        .min_size(size),
                )
            });
            (response, command.clone(), *disabled)
        }
        Row::Symbol { index, label } => {
            let job = result_job(ui, icon::FILE_CODE, label, "", term);
            let response = quick_result_row(ui, job, selected);
            (response, Command::GoToSymbol(*index), None)
        }
        Row::Line {
            document,
            label,
            input,
        } => {
            let job = result_job(ui, icon::CARET_RIGHT, label, "", "");
            let response = quick_result_row(ui, job, selected);
            (
                response,
                Command::NavigateTo(*document, input.clone()),
                None,
            )
        }
    }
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
    let size = [ui.available_width(), ROW_HEIGHT];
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
            |ctx| app.render_component(ctx, |workbench| workbench.command_bar(ctx)),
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
            app.view.navigation.mode = Some(NavigationMode::CommandBar);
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
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        app.execute(Command::GoToLine, &ctx);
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
        app.view.navigation.mode = Some(NavigationMode::CommandBar);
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

    fn bar(app: &mut LumenApp, query: &str) -> (egui::Context, egui::FullOutput) {
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        app.execute(Command::SearchEverything, &ctx);
        app.view.navigation.query = query.into();
        frame(app, &ctx, 900.0, vec![]);
        frame(app, &ctx, 900.0, vec![]);
        let output = frame(app, &ctx, 900.0, vec![]);
        (ctx, output)
    }

    #[test]
    fn plain_text_finds_files_and_commands_together() {
        let mut app = LumenApp::default();
        app.view.navigation.recent = vec!["/p/settings_view.rs".into(), "/p/other.rs".into()];
        let (_, output) = bar(&mut app, "settings");
        let file = text_position(&output.shapes, "settings_view.rs").expect("the file");
        let command = text_position(&output.shapes, "Open Settings").expect("the command");
        assert!(file.y < command.y, "a file named like that comes first");
        // Letters scattered through a path do not outrank a command that says it.
        app.view.navigation.recent = vec!["/p/s/e/t/t/i/n/g/s.rs".into()];
        let (_, output) = bar(&mut app, "settings");
        let file = text_position(&output.shapes, "s.rs").expect("the file");
        let command = text_position(&output.shapes, "Open Settings").expect("the command");
        assert!(command.y < file.y);
    }

    #[test]
    fn every_matching_file_is_still_listed_after_the_commands() {
        let mut app = LumenApp::default();
        app.view.navigation.recent = (0..20)
            .map(|index| format!("/p/settings_{index}.rs").into())
            .collect();
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        app.execute(Command::SearchEverything, &ctx);
        app.view.navigation.query = "settings".into();
        app.render_component(&ctx, |workbench| {
            let rows = workbench.bar_results().rows;
            let files = rows
                .iter()
                .filter(|row| matches!(row, Row::File(_)))
                .count();
            assert_eq!(files, 20);
            let first = |found: fn(&Row) -> bool| rows.iter().position(found).unwrap();
            assert!(first(|row| matches!(row, Row::Command { .. })) <= FILES_FIRST + 2);
        });
    }

    #[test]
    fn shortcuts_open_the_same_field_with_their_prefix() {
        let mut app = LumenApp::default();
        app.editor.new_file();
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        for (command, prefix) in [
            (Command::SearchEverything, ""),
            (Command::QuickOpen, ""),
            (Command::Palette, ">"),
            (Command::ShowDocumentSymbols, "@"),
            (Command::GoToLine, ":"),
        ] {
            app.execute(command, &ctx);
            assert_eq!(app.view.navigation.mode, Some(NavigationMode::CommandBar));
            assert_eq!(app.view.navigation.query, prefix);
        }
        // What is typed goes after the prefix, not before it.
        frame(&mut app, &ctx, 900.0, vec![]);
        frame(&mut app, &ctx, 900.0, vec![]);
        frame(&mut app, &ctx, 900.0, vec![egui::Event::Text("12".into())]);
        assert_eq!(app.view.navigation.query, ":12");
    }

    #[test]
    fn symbols_say_why_they_are_missing_without_a_language_server() {
        let mut app = LumenApp::default();
        let (_, output) = bar(&mut app, "@");
        assert!(text_position(&output.shapes, "Open a text document").is_some());
        app.editor.new_file();
        let (ctx, _) = bar(&mut app, "@");
        app.update_command_bar_symbols();
        let output = frame(&mut app, &ctx, 900.0, vec![]);
        assert!(text_position(&output.shapes, "No language server provides").is_some());
        frame(&mut app, &ctx, 900.0, vec![key(egui::Key::Enter)]);
        assert!(app.view.navigation.mode.is_some(), "nothing to choose");
    }

    #[test]
    fn a_line_is_previewed_and_a_bad_one_explained() {
        let mut app = LumenApp::default();
        app.editor.new_file();
        let (_, output) = bar(&mut app, ":7:3");
        assert!(text_position(&output.shapes, "Go to line 7, column 3").is_some());
        let (ctx, output) = bar(&mut app, ":seven");
        assert!(text_position(&output.shapes, "Enter a line number").is_some());
        frame(&mut app, &ctx, 900.0, vec![key(egui::Key::Enter)]);
        assert!(app.view.pending_goto.is_none());
    }
}
