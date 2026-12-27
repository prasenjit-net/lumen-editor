//! Task run output: a read-only, bounded log in the bottom panel slot beside the
//! Terminal and Output tabs. Hiding the panel or switching tabs never pauses or
//! stops a run; only Stop does.
use super::{
    Workbench,
    bottom_tabs::{ActiveBottom, as_panel_tabs},
    terminal::{TerminalStyle, cell_advance, terminal_line},
    theme,
    widgets::{HeaderAction, MenuItem, tabbed_panel_header_with_menu},
};
use crate::{
    app::{
        command::Command,
        task_runs::{Readiness, RunOutcome, RunState, TaskRun},
        terminal_keys::{canvas_id, hold_focus},
    },
    icon,
    model::task_output::{LogLine, Stream},
};
use eframe::egui::{self, FontId, RichText, ScrollArea, TopBottomPanel};
use std::time::{Duration, Instant};

const DEFAULT_HEIGHT: f32 = 220.0;
const MIN_HEIGHT: f32 = 120.0;
const MAX_HEIGHT: f32 = 520.0;
/// Below this header width the output commands move into an overflow menu.
const NARROW_HEADER_WIDTH: f32 = 520.0;

fn clock(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

fn status_text(run: &TaskRun, now: Instant) -> String {
    let state = match &run.state {
        RunState::Running => match &run.readiness {
            Readiness::Waiting { pattern, .. } => format!("Starting, waiting for \"{pattern}\""),
            Readiness::Ready => "Running · ready".to_string(),
            _ => "Running".to_string(),
        },
        RunState::Stopping => "Stopping…".to_string(),
        RunState::Finished(outcome) => outcome.summary(),
    };
    format!("{state} · {}", clock(run.elapsed(now)))
}

impl Workbench<'_> {
    pub(crate) fn task_output_panel(&mut self, ctx: &egui::Context) {
        if !self.view.task_runs.panel_open {
            return;
        }
        let Some(run_id) = self.view.task_runs.selected_run().map(|run| run.id) else {
            // The selected run is gone (closed or evicted): the slot has nothing to show.
            self.view.task_runs.panel_open = false;
            return;
        };
        let colors = theme::palette(&ctx.style().visuals);
        let font_size = self.view.settings.number("terminal.font_size", None);
        let font = FontId::monospace(font_size);
        let panel_divider = self.view.settings.boolean("terminal.panel_divider");
        let entries = self.bottom_tab_entries(ActiveBottom::Run);
        let (active, has_output) = self
            .view
            .task_runs
            .get(run_id)
            .map(|run| (run.is_active(), run.has_output()))
            .unwrap_or_default();
        let can_ask = self.view.can_ask_agent();
        let style = self.terminal_style(ctx);
        let focus_request = std::mem::take(&mut self.view.task_runs.focus_canvas);
        let now = Instant::now();
        let mut commands = Vec::new();
        TopBottomPanel::bottom("terminal")
            .default_height(DEFAULT_HEIGHT)
            .height_range(MIN_HEIGHT..=MAX_HEIGHT)
            .resizable(true)
            .show_separator_line(panel_divider)
            .frame(super::widgets::canvas(ctx))
            .show(ctx, |ui| {
                super::widgets::pane(ui, colors.panel, |ui| {
                    ui.set_min_size(ui.available_size());
                    // Claim the allocated height up-front so the log cannot resize the
                    // persisted panel.
                    ui.set_min_height(ui.available_height());
                    let tabs = as_panel_tabs(&entries);
                    let mut actions = vec![
                        HeaderAction {
                            glyph: icon::STOP,
                            tooltip: "Stop task",
                            command: Command::StopTaskRun(run_id),
                            enabled: active
                                && !matches!(
                                    self.view.task_runs.get(run_id).map(|run| &run.state),
                                    Some(RunState::Stopping)
                                ),
                        },
                        HeaderAction {
                            glyph: icon::REFRESH,
                            tooltip: "Restart task",
                            command: Command::RestartTaskRun(run_id),
                            enabled: true,
                        },
                        HeaderAction {
                            glyph: icon::CLEAR_ALL,
                            tooltip: "Clear this view (the task keeps running)",
                            command: Command::ClearTaskOutput(run_id),
                            enabled: has_output,
                        },
                        HeaderAction {
                            glyph: icon::COPY,
                            tooltip: "Copy output",
                            command: Command::CopyTaskOutput(run_id),
                            enabled: has_output,
                        },
                        HeaderAction {
                            glyph: icon::FLOPPY_DISK,
                            tooltip: "Save output to a file (what Lumen retained)",
                            command: Command::SaveTaskOutput(run_id),
                            enabled: has_output,
                        },
                        HeaderAction {
                            glyph: icon::X,
                            tooltip: "Close this task tab",
                            command: Command::CloseTaskRun(run_id),
                            enabled: true,
                        },
                        HeaderAction {
                            glyph: icon::CARET_DOWN,
                            tooltip: "Hide panel (tasks keep running)",
                            command: Command::HideTaskPanel,
                            enabled: true,
                        },
                    ];
                    // A narrow header keeps Stop, Restart, Close and Hide at the edge and moves
                    // the output commands into one overflow menu in a stable order.
                    let mut overflow = Vec::new();
                    if ui.available_width() < NARROW_HEADER_WIDTH {
                        let moved: Vec<HeaderAction> = actions
                            .iter()
                            .filter(|action| {
                                matches!(
                                    action.command,
                                    Command::ClearTaskOutput(_)
                                        | Command::CopyTaskOutput(_)
                                        | Command::SaveTaskOutput(_)
                                )
                            })
                            .map(|action| HeaderAction {
                                glyph: action.glyph,
                                tooltip: action.tooltip,
                                command: action.command.clone(),
                                enabled: action.enabled,
                            })
                            .collect();
                        actions.retain(|action| {
                            !matches!(
                                action.command,
                                Command::ClearTaskOutput(_)
                                    | Command::CopyTaskOutput(_)
                                    | Command::SaveTaskOutput(_)
                            )
                        });
                        for action in moved {
                            let mut item = MenuItem::new(action.tooltip, action.command);
                            if !action.enabled {
                                item = item.unless(Some("No output yet"));
                            }
                            overflow.push(item.entry());
                        }
                    }
                    let menu = (!overflow.is_empty())
                        .then_some(("More task output actions", &overflow[..]));
                    if let Some(command) = tabbed_panel_header_with_menu(ui, &tabs, &actions, menu)
                    {
                        commands.push(command);
                    }
                    let Some(run) = self.view.task_runs.get(run_id) else {
                        return;
                    };
                    ui.horizontal(|ui| {
                        ui.add_space(10.0);
                        let color = match run.outcome() {
                            Some(outcome) if outcome.is_success() => colors.success,
                            Some(RunOutcome::Cancelled) => colors.muted,
                            Some(_) => colors.error,
                            None => colors.text,
                        };
                        ui.label(
                            RichText::new(status_text(run, now))
                                .size(crate::ui::theme::META_SIZE)
                                .color(color),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_space(8.0);
                            if can_ask && run.failed() && super::widgets::ask_to_fix_button(ui) {
                                commands.push(Command::AskToFix(run_id));
                            }
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    let text = RichText::new(run.command_line.clone())
                                        .size(crate::ui::theme::META_SIZE)
                                        .color(colors.muted);
                                    ui.add(egui::Label::new(text).truncate());
                                },
                            );
                        });
                    });
                    egui::Frame::default()
                        .fill(colors.bg)
                        .corner_radius(crate::ui::theme::CONTROL_RADIUS)
                        .inner_margin(egui::Margin::symmetric(7, 5))
                        .show(ui, |ui| {
                            if run.is_pty() {
                                pty_view(ui, ctx, run, &style, &mut commands, focus_request);
                            } else {
                                log_view(ui, run, &font, &colors, run_id);
                            }
                        });
                });
            });
        for command in commands {
            self.command(command);
        }
    }
}

/// A pseudo-terminal run: the emulator's screen, with keyboard input going to the
/// process while the canvas has focus. It shares the integrated terminal's canvas
/// id, so global shortcuts stay out of the way exactly as they do there.
fn pty_view(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    run: &TaskRun,
    style: &TerminalStyle,
    commands: &mut Vec<Command>,
    focus_request: bool,
) {
    let colors = style.colors;
    let cell_width = cell_advance(ui, &style.font);
    let rows = ((ui.available_height() - 10.0) / style.line_height)
        .floor()
        .max(1.0) as u16;
    let columns = ((ui.available_width() - 14.0) / cell_width)
        .floor()
        .max(1.0) as u16;
    if run.is_active() && run.pty_size != (rows, columns) {
        commands.push(Command::ResizeTaskTerminal(run.id, rows, columns));
    }
    let focused = ctx.memory(|memory| memory.has_focus(canvas_id()));
    let cursor_visible = run.accepts_input() && focused;
    // The canvas takes focus and input even before the first output arrives: a
    // quiet program waiting for a line must still be typeable.
    let canvas_rect = ui.available_rect_before_wrap();
    match run.screen.as_ref() {
        None => {
            ui.label(
                RichText::new(if run.is_active() {
                    "Waiting for output…"
                } else {
                    "The task produced no output."
                })
                .size(crate::ui::theme::META_SIZE)
                .color(colors.muted),
            );
        }
        Some(screen) => {
            ScrollArea::vertical()
                .id_salt(("task_pty", run.id))
                .auto_shrink(false)
                .stick_to_bottom(true)
                .show_rows(ui, style.line_height, screen.rows, |ui, range| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for row in range {
                        if let Some(cells) = screen.row(row) {
                            ui.add(
                                egui::Label::new(terminal_line(
                                    cells,
                                    &style.font,
                                    style.line_height,
                                    &style.cursor_style,
                                    cursor_visible,
                                    style.color_scheme,
                                    colors,
                                ))
                                .wrap_mode(egui::TextWrapMode::Extend),
                            );
                        }
                    }
                });
        }
    }
    let canvas = ui.interact(canvas_rect, canvas_id(), egui::Sense::click());
    if canvas.clicked() || focus_request {
        canvas.request_focus();
    }
    if run.accepts_input() {
        hold_focus(ctx);
    }
}

fn log_view(
    ui: &mut egui::Ui,
    run: &TaskRun,
    font: &FontId,
    colors: &theme::Palette,
    run_id: crate::app::task_runs::RunId,
) {
    let row_height = ui.fonts_mut(|fonts| fonts.row_height(font)) + 1.0;
    let notice = run.log.truncation_notice();
    let partial: Vec<LogLine> = run.log.partial();
    let lines = run.log.lines();
    let total = usize::from(notice.is_some()) + lines.len() + partial.len();
    if total == 0 {
        ui.label(
            RichText::new(if run.is_active() {
                "Waiting for output…"
            } else {
                "The task produced no output."
            })
            .size(crate::ui::theme::META_SIZE)
            .color(colors.muted),
        );
        return;
    }
    ScrollArea::both()
        .id_salt(("task_log", run_id))
        .auto_shrink(false)
        .stick_to_bottom(true)
        .show_rows(ui, row_height, total, |ui, range| {
            let offset = usize::from(notice.is_some());
            for row in range {
                if row < offset {
                    ui.add(
                        egui::Label::new(
                            RichText::new(notice.clone().unwrap_or_default())
                                .font(font.clone())
                                .color(colors.warning),
                        )
                        .wrap_mode(egui::TextWrapMode::Extend),
                    );
                    continue;
                }
                let index = row - offset;
                let line = if index < lines.len() {
                    &lines[index]
                } else {
                    &partial[index - lines.len()]
                };
                let color = match line.stream {
                    Stream::Stdout => colors.text,
                    Stream::Stderr => colors.warning,
                };
                ui.add(
                    egui::Label::new(RichText::new(&line.text).font(font.clone()).color(color))
                        .wrap_mode(egui::TextWrapMode::Extend),
                );
            }
        });
}

#[cfg(test)]
mod tests {
    use crate::{
        app::{LumenApp, command::Command, terminal_keys::canvas_id},
        model::task_output::Stream,
        services::task_process::{ExitReport, TaskEvent, fake::FakeTaskLauncher},
    };
    use eframe::egui;
    use lumen_task_core::{Scope, TaskKey};
    use std::sync::Arc;

    struct Fixture {
        app: LumenApp,
        fake: FakeTaskLauncher,
        ctx: egui::Context,
        _root: tempfile::TempDir,
    }

    fn fixture(tasks: usize) -> Fixture {
        let root = tempfile::tempdir().unwrap();
        let path = crate::services::tasks::workspace_path(root.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut text = String::from("schema_version = 1\n");
        for n in 0..tasks {
            text.push_str(&format!(
                "\n[[tasks]]\nid = \"t{n}\"\nlabel = \"Task number {n}\"\ntype = \"process\"\ncommand = \"echo\"\nargs = [\"hi\"]\nsave = \"none\"\ninstance_policy = \"parallel\"\n"
            ));
        }
        text.push_str(
            "\n[[tasks]]\nid = \"term\"\nlabel = \"Shell task\"\ntype = \"shell\"\ncommand = \"echo hi\"\nsave = \"none\"\n",
        );
        std::fs::write(&path, text).unwrap();
        let fake = FakeTaskLauncher::default();
        let mut app = LumenApp::default();
        app.editor.workspace = Some(root.path().to_path_buf());
        app.task_launcher = Arc::new(fake.clone());
        let ids: Vec<String> = (0..tasks)
            .map(|n| format!("t{n}"))
            .chain(["term".to_string()])
            .collect();
        for id in ids {
            let (def, _) = app.read_task(&TaskKey::new(Scope::Workspace, id)).unwrap();
            app.task_trust
                .trust(root.path(), &lumen_task_core::execution_digest(&def))
                .unwrap();
        }
        let ctx = egui::Context::default();
        crate::ui::theme::configure_ui(&ctx);
        // Headless frames do not advance time, so a smooth scroll would not finish.
        ctx.style_mut(|style| style.scroll_animation = egui::style::ScrollAnimation::none());
        Fixture {
            app,
            fake,
            ctx,
            _root: root,
        }
    }

    impl Fixture {
        fn run(&mut self, n: usize) {
            self.app.execute(
                Command::RunTask(TaskKey::new(Scope::Workspace, format!("t{n}"))),
                &self.ctx,
            );
        }

        fn frame(&mut self, width: f32) -> egui::FullOutput {
            self.frame_with(width, Vec::new())
        }

        fn frame_with(&mut self, width: f32, events: Vec<egui::Event>) -> egui::FullOutput {
            let mut output = None;
            for round in 0..3 {
                output = Some(self.ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 600.0),
                        )),
                        // Input events belong to the first pass only.
                        events: if round == 0 {
                            events.clone()
                        } else {
                            Vec::new()
                        },
                        ..Default::default()
                    },
                    |ctx| {
                        self.app.handle_events(ctx);
                        self.app
                            .render_component(ctx, |workbench| workbench.terminal_panel(ctx));
                        self.app
                            .render_component(ctx, |workbench| workbench.output_panel(ctx));
                        self.app
                            .render_component(ctx, |workbench| workbench.task_output_panel(ctx));
                    },
                ));
            }
            output.unwrap()
        }
    }

    fn rect_of(output: &egui::FullOutput, needle: &str) -> Option<egui::Rect> {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text.contains(needle) => {
                Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
            }
            _ => None,
        })
    }

    #[test]
    fn the_panel_shows_status_command_output_and_stderr_separately() {
        let mut f = fixture(1);
        f.run(0);
        {
            let state = f.fake.process(0);
            let mut state = state.lock().unwrap();
            state
                .queued
                .push(TaskEvent::Output(Stream::Stdout, b"hello out\n".to_vec()));
            state
                .queued
                .push(TaskEvent::Output(Stream::Stderr, b"careful err\n".to_vec()));
        }
        f.app.poll_task_runs(&f.ctx);
        let output = f.frame(900.0);
        assert!(rect_of(&output, "Running").is_some());
        assert!(rect_of(&output, "echo hi").is_some(), "the command line");
        assert!(rect_of(&output, "hello out").is_some());
        assert!(rect_of(&output, "careful err").is_some());
        assert!(rect_of(&output, "Task number 0").is_some(), "its tab");
        assert!(rect_of(&output, "Terminal").is_some() && rect_of(&output, "Output").is_some());
        // Finishing updates the status; hiding the panel never stops the run.
        {
            let state = f.fake.process(0);
            let mut state = state.lock().unwrap();
            state.exit = Some(ExitReport::Code(0));
            state.queued.push(TaskEvent::Closed(Stream::Stdout));
            state.queued.push(TaskEvent::Closed(Stream::Stderr));
        }
        f.app.poll_task_runs(&f.ctx);
        assert!(rect_of(&f.frame(900.0), "Succeeded").is_some());
        f.app.execute(Command::HideTaskPanel, &f.ctx);
        assert!(rect_of(&f.frame(900.0), "hello out").is_none());
        assert!(
            !f.app.view.task_runs.runs().is_empty(),
            "hiding keeps the run"
        );
    }

    #[test]
    fn terminal_and_output_headers_list_the_runs_and_switching_works() {
        let mut f = fixture(2);
        f.run(0);
        f.run(1);
        f.app.execute(Command::ShowOutput, &f.ctx);
        assert!(!f.app.view.task_runs.panel_open);
        let output = f.frame(900.0);
        assert!(
            rect_of(&output, "Task number 0").is_some()
                && rect_of(&output, "Task number 1").is_some()
        );
        let first = f.app.view.task_runs.runs()[0].id;
        f.app.execute(Command::ShowTaskRun(first), &f.ctx);
        assert!(
            f.app.view.task_runs.panel_open && !f.app.view.output.open && !f.app.view.terminal.open
        );
        f.app.execute(Command::ShowOutput, &f.ctx);
        assert!(!f.app.view.task_runs.panel_open && f.app.view.output.open);
    }

    #[test]
    fn many_tabs_stay_inside_the_header_and_the_selected_one_is_reachable() {
        let mut f = fixture(12);
        for n in 0..12 {
            f.run(n);
            // Finish each so the concurrency limit never blocks the next one.
            let state = f.fake.process(n);
            let mut state = state.lock().unwrap();
            state.exit = Some(ExitReport::Code(0));
            state.queued.push(TaskEvent::Closed(Stream::Stdout));
            state.queued.push(TaskEvent::Closed(Stream::Stderr));
            drop(state);
            f.app.poll_task_runs(&f.ctx);
        }
        let last = f.app.view.task_runs.runs()[11].id;
        f.app.execute(Command::ShowTaskRun(last), &f.ctx);
        let width = 600.0;
        let output = f.frame(width);
        let hide = rect_of(&output, crate::icon::CARET_DOWN).expect("the hide action");
        assert!(
            hide.right() <= width && hide.left() > width - 40.0,
            "actions stay at the right edge: {hide:?}"
        );
        let selected = rect_of(&output, "Task number 11").expect("the selected tab is drawn");
        assert!(
            selected.left() >= 0.0 && selected.right() <= hide.left(),
            "the selected tab was scrolled into view, clear of the actions: {selected:?}"
        );
    }

    #[test]
    fn a_narrow_header_moves_output_commands_into_one_overflow_menu() {
        let mut f = fixture(1);
        f.run(0);
        let wide = f.frame(900.0);
        for glyph in [
            crate::icon::CLEAR_ALL,
            crate::icon::COPY,
            crate::icon::FLOPPY_DISK,
        ] {
            assert!(
                rect_of(&wide, glyph).is_some(),
                "{glyph:?} is a button at 900px"
            );
        }
        let narrow = f.frame(420.0);
        for glyph in [
            crate::icon::CLEAR_ALL,
            crate::icon::COPY,
            crate::icon::FLOPPY_DISK,
        ] {
            assert!(
                rect_of(&narrow, glyph).is_none(),
                "{glyph:?} moved into the menu at 420px"
            );
        }
        // Stop, Restart, Close and Hide stay at the edge.
        for glyph in [
            crate::icon::STOP,
            crate::icon::REFRESH,
            crate::icon::X,
            crate::icon::CARET_DOWN,
        ] {
            let rect = rect_of(&narrow, glyph).unwrap_or_else(|| panic!("{glyph:?} stays"));
            assert!(rect.right() <= 420.0, "{glyph:?} inside the header");
        }
    }

    #[test]
    fn closing_the_selected_run_hides_an_empty_panel() {
        let mut f = fixture(1);
        f.run(0);
        let id = f.app.view.task_runs.runs()[0].id;
        {
            let state = f.fake.process(0);
            let mut state = state.lock().unwrap();
            state.exit = Some(ExitReport::Code(0));
            state.queued.push(TaskEvent::Closed(Stream::Stdout));
            state.queued.push(TaskEvent::Closed(Stream::Stderr));
        }
        f.app.poll_task_runs(&f.ctx);
        f.app.execute(Command::CloseTaskRun(id), &f.ctx);
        let _ = f.frame(900.0);
        assert!(!f.app.view.task_runs.panel_open, "no run left to show");
    }

    fn run_terminal_task(f: &mut Fixture) {
        f.app.execute(
            Command::RunTask(TaskKey::new(Scope::Workspace, "term")),
            &f.ctx,
        );
    }

    #[test]
    fn a_terminal_run_draws_the_emulator_screen_and_sizes_the_pty_to_the_panel() {
        let mut f = fixture(0);
        run_terminal_task(&mut f);
        f.fake
            .process(0)
            .lock()
            .unwrap()
            .queued
            .push(TaskEvent::Output(
                Stream::Stdout,
                b"\x1b[32mgreen\x1b[0m line\r\nprompt$ ".to_vec(),
            ));
        f.app.poll_task_runs(&f.ctx);
        let output = f.frame(900.0);
        assert!(rect_of(&output, "green line").is_some() || rect_of(&output, "line").is_some());
        assert!(rect_of(&output, "prompt$").is_some());
        assert!(
            rect_of(&output, "\u{1b}").is_none(),
            "no raw escape bytes are shown"
        );
        let size = f
            .fake
            .process(0)
            .lock()
            .unwrap()
            .size
            .expect("the PTY was sized");
        assert!(
            size.0 >= 1 && size.1 > 40,
            "columns follow the panel width: {size:?}"
        );
        let wide = size.1;
        f.frame(500.0);
        let narrow = f.fake.process(0).lock().unwrap().size.unwrap().1;
        assert!(
            narrow < wide,
            "a narrower panel gives fewer columns ({narrow} < {wide})"
        );
    }

    #[test]
    fn typing_in_a_focused_terminal_run_is_sent_to_the_process() {
        let mut f = fixture(0);
        run_terminal_task(&mut f);
        // Showing an interactive run gives its canvas the keyboard.
        f.frame(900.0);
        f.frame_with(900.0, vec![egui::Event::Text("ls".into())]);
        f.frame_with(
            900.0,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(f.fake.process(0).lock().unwrap().written, b"ls\r");
        // A finished run takes no more input.
        {
            let state = f.fake.process(0);
            let mut state = state.lock().unwrap();
            state.exit = Some(ExitReport::Code(0));
            state.queued.push(TaskEvent::Closed(Stream::Stdout));
            state.queued.push(TaskEvent::Closed(Stream::Stderr));
        }
        f.app.poll_task_runs(&f.ctx);
        f.frame_with(900.0, vec![egui::Event::Text("late".into())]);
        assert_eq!(f.fake.process(0).lock().unwrap().written, b"ls\r");
    }

    fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// One frame of the parts of the workbench that also listen for keys.
    fn workbench_frame(f: &mut Fixture, modifiers: egui::Modifiers, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 700.0),
            )),
            modifiers,
            events,
            ..Default::default()
        };
        let app = &mut f.app;
        let _ = f.ctx.run(input, |ctx| {
            app.handle_events(ctx);
            app.render_component(ctx, |workbench| workbench.sidebar(ctx));
            app.render_component(ctx, |workbench| workbench.agent_panel(ctx));
            app.render_component(ctx, |workbench| workbench.task_output_panel(ctx));
            app.render_component(ctx, |workbench| workbench.terminal_panel(ctx));
            app.render_component(ctx, |workbench| workbench.editor(ctx));
            app.render_component(ctx, |workbench| workbench.command_bar(ctx));
        });
    }

    fn has_keyboard(f: &Fixture) -> bool {
        f.ctx.memory(|memory| memory.has_focus(canvas_id()))
    }

    /// A focused terminal beside an open Find bar and a selected Explorer file.
    fn busy_workbench(shell: bool) -> Fixture {
        let mut f = fixture(0);
        crate::platform::fonts::configure(&f.ctx);
        let file = f._root.path().join("kept.txt");
        std::fs::write(&file, "text").unwrap();
        f.app.open_file(file.clone());
        workbench_frame(&mut f, egui::Modifiers::NONE, Vec::new());
        f.app.execute(Command::Find, &f.ctx);
        workbench_frame(&mut f, egui::Modifiers::NONE, Vec::new());
        if shell {
            f.app.view.terminal.open = true;
        } else {
            run_terminal_task(&mut f);
        }
        workbench_frame(&mut f, egui::Modifiers::NONE, Vec::new());
        f.app.view.explorer_selection = Some(crate::app::view_state::ExplorerSelection::File(file));
        f.app.view.explorer_focused = true;
        f.ctx.memory_mut(|memory| memory.request_focus(canvas_id()));
        for _ in 0..2 {
            workbench_frame(&mut f, egui::Modifiers::NONE, Vec::new());
        }
        assert!(has_keyboard(&f));
        f
    }

    fn find_is_open(f: &Fixture) -> bool {
        f.app.view.find.values().any(|find| find.open)
    }

    #[test]
    fn a_focused_terminal_gets_every_key_and_keeps_the_keyboard() {
        use egui::{Key, Modifiers};
        let keys = [
            (Key::Escape, Modifiers::NONE, &b"\x1b"[..]),
            (Key::Tab, Modifiers::NONE, b"\t"),
            (Key::Tab, Modifiers::SHIFT, b"\x1b[Z"),
            (Key::ArrowUp, Modifiers::NONE, b"\x1b[A"),
            (Key::ArrowDown, Modifiers::NONE, b"\x1b[B"),
            (Key::ArrowRight, Modifiers::NONE, b"\x1b[C"),
            (Key::ArrowLeft, Modifiers::NONE, b"\x1b[D"),
            (Key::Delete, Modifiers::NONE, b"\x1b[3~"),
            (Key::Enter, Modifiers::NONE, b"\r"),
            (Key::R, Modifiers::CTRL, b"\x12"),
            // Lumen uses these elsewhere: completion, rename, definition, tabs.
            (Key::Space, Modifiers::CTRL, b"\0"),
            (Key::F2, Modifiers::NONE, b"\x1bOQ"),
            (Key::F12, Modifiers::NONE, b"\x1b[24~"),
            (Key::Insert, Modifiers::NONE, b"\x1b[2~"),
            (Key::ArrowUp, Modifiers::SHIFT, b"\x1b[1;2A"),
            (Key::ArrowRight, Modifiers::CTRL, b"\x1b[1;5C"),
            (Key::Home, Modifiers::SHIFT, b"\x1b[1;2H"),
            (Key::Backspace, Modifiers::ALT, b"\x1b\x7f"),
        ];
        for shell in [false, true] {
            let mut f = busy_workbench(shell);
            let mut expected = Vec::new();
            for (pressed, modifiers, bytes) in keys {
                f.app.view.terminal.error = None;
                workbench_frame(&mut f, modifiers, vec![key(pressed, modifiers)]);
                // Focus moves at the end of a frame or the start of the next.
                workbench_frame(&mut f, Modifiers::NONE, Vec::new());
                assert!(has_keyboard(&f), "{pressed:?} moved the keyboard away");
                assert!(find_is_open(&f), "{pressed:?} also reached Find");
                assert!(f.app.view.delete_prompt.is_none() && f.app.view.explorer_edit.is_none());
                expected.extend_from_slice(bytes);
                if shell {
                    // No shell runs in tests; input to it says so.
                    assert!(f.app.view.terminal.error.is_some(), "{pressed:?} was lost");
                }
            }
            if !shell {
                assert_eq!(f.fake.process(0).lock().unwrap().written, expected);
            }
        }
    }

    #[test]
    fn control_c_interrupts_unless_shift_asks_for_the_clipboard() {
        use egui::{Event, Modifiers};
        let mut f = busy_workbench(false);
        let written = |f: &Fixture| f.fake.process(0).lock().unwrap().written.clone();
        workbench_frame(
            &mut f,
            Modifiers::CTRL | Modifiers::SHIFT,
            vec![Event::Copy],
        );
        // The context menu's Copy arrives without a key held.
        workbench_frame(&mut f, Modifiers::NONE, vec![Event::Copy]);
        assert!(written(&f).is_empty());
        workbench_frame(&mut f, Modifiers::CTRL, vec![Event::Copy]);
        workbench_frame(&mut f, Modifiers::CTRL, vec![Event::Cut]);
        workbench_frame(&mut f, Modifiers::CTRL, vec![Event::Paste("ls".into())]);
        assert_eq!(written(&f), b"\x03\x18ls");
    }

    #[test]
    fn command_shortcuts_and_the_command_bar_are_not_sent_to_the_terminal() {
        use egui::{Event, Key, Modifiers};
        let mut f = busy_workbench(false);
        let command = Modifiers {
            mac_cmd: true,
            command: true,
            ..Default::default()
        };
        workbench_frame(&mut f, command, vec![key(Key::ArrowLeft, command)]);
        assert!(f.fake.process(0).lock().unwrap().written.is_empty());
        f.app.execute(Command::Palette, &f.ctx);
        let typed = vec![
            Event::Text("open".into()),
            key(Key::Escape, Modifiers::NONE),
        ];
        workbench_frame(&mut f, Modifiers::NONE, typed);
        assert!(f.fake.process(0).lock().unwrap().written.is_empty());
        assert!(
            f.app.view.navigation.mode.is_none(),
            "Escape closed the bar"
        );
    }

    #[test]
    fn option_types_on_a_mac_and_alt_is_an_escape_elsewhere() {
        use egui::{Event, Key, Modifiers};
        let mut f = busy_workbench(false);
        let typed = vec![key(Key::B, Modifiers::ALT), Event::Text("@".into())];
        workbench_frame(&mut f, Modifiers::ALT, typed);
        let expected: &[u8] = if cfg!(target_os = "macos") {
            b"@"
        } else {
            b"\x1b@"
        };
        assert_eq!(f.fake.process(0).lock().unwrap().written, expected);
    }

    #[test]
    fn a_task_can_ask_for_other_arrow_codes_and_marked_pastes() {
        use egui::{Event, Key, Modifiers};
        let mut f = busy_workbench(false);
        let modes = b"\x1b[?1h\x1b[?2004h".to_vec();
        f.fake
            .process(0)
            .lock()
            .unwrap()
            .queued
            .push(TaskEvent::Output(Stream::Stdout, modes));
        f.app.poll_task_runs(&f.ctx);
        let events = vec![key(Key::ArrowUp, Modifiers::NONE), Event::Paste("a".into())];
        workbench_frame(&mut f, Modifiers::NONE, events);
        assert_eq!(
            f.fake.process(0).lock().unwrap().written,
            b"\x1bOA\x1b[200~a\x1b[201~"
        );
    }

    /// Alt and a number, with the character a US Mac layout would type.
    fn go_to(f: &mut Fixture, number: egui::Key) {
        let alt = egui::Modifiers::ALT;
        let events = vec![key(number, alt), egui::Event::Text("¡".into())];
        workbench_frame(f, alt, events);
        for _ in 0..2 {
            workbench_frame(f, egui::Modifiers::NONE, Vec::new());
        }
    }

    #[test]
    fn alt_and_a_number_moves_the_keyboard_from_a_terminal_and_back() {
        use crate::app::view_state::Activity;
        use egui::Key;
        let mut f = busy_workbench(true);
        let text = crate::app::editor_action::text_widget_id(f.app.editor.active().unwrap().id);
        let in_text = |f: &Fixture| f.ctx.memory(|memory| memory.has_focus(text));

        go_to(&mut f, Key::Num2);
        assert!(in_text(&f) && f.app.view.terminal.open);
        assert_eq!(f.app.editor.active().unwrap().text, "text");
        go_to(&mut f, Key::Num3);
        assert!(has_keyboard(&f));

        f.app.view.sidebar_visible = false;
        go_to(&mut f, Key::Num1);
        assert!(f.app.view.sidebar_visible && f.app.view.explorer_focused);
        assert!(
            !f.ctx.wants_keyboard_input(),
            "the tree gets the arrow keys"
        );
        go_to(&mut f, Key::Num2);
        assert!(in_text(&f) && !f.app.view.explorer_focused);

        for activity in [Activity::Search, Activity::RunDebug] {
            f.app.view.activity = activity;
            go_to(&mut f, Key::Num3);
            assert!(has_keyboard(&f));
            go_to(&mut f, Key::Num1);
            let focused = f.ctx.memory(|memory| memory.focused());
            assert!(focused.is_some() && !has_keyboard(&f) && !in_text(&f));
        }

        // A closed terminal opens.
        f.app.close_terminal();
        go_to(&mut f, Key::Num3);
        assert!(f.app.view.terminal.open && has_keyboard(&f));
        f.app.close_terminal();
        f.app.view.terminal.open = true;
    }

    #[test]
    fn alt_4_focuses_whatever_the_agent_panel_shows_and_leaves_nothing_pending() {
        use egui::Key;
        use lumen_agent_core::{ProviderId, testing::FakeBackend};
        let mut f = busy_workbench(true);
        let provider = ProviderId::Codex;
        f.app.view.native_agents = Some(crate::app::agent_hub::AgentHub::new(
            vec![(provider, Box::new(FakeBackend::new(provider)))],
            crate::model::agent_registry::Registry::new(),
        ));
        f.app.view.agent_panel.restore_provider(provider);
        let visit = |f: &mut Fixture, what: &str| {
            go_to(f, Key::Num4);
            assert!(f.app.view.agents.open);
            let focused = f.ctx.memory(|memory| memory.focused());
            assert!(focused.is_some() && !has_keyboard(f), "{what}");
            assert!(!f.app.view.agent_panel.take_composer_focus(), "{what}");
            go_to(f, Key::Num3);
            assert!(has_keyboard(f), "{what}");
            focused
        };
        let start = visit(&mut f, "no chat yet");
        f.app.view.agent_panel.toggle_history(provider);
        visit(&mut f, "an empty history");
        f.app.view.agent_panel.back_to_chat(provider);
        f.app.execute(Command::NativeNewSession(provider), &f.ctx);
        let composer = visit(&mut f, "a chat");
        assert_ne!(start, composer);
    }

    #[test]
    fn panel_shortcuts_wait_for_the_command_bar_and_explain_disabled_agents() {
        let mut f = busy_workbench(true);
        f.app.execute(Command::Palette, &f.ctx);
        go_to(&mut f, egui::Key::Num2);
        assert!(f.app.view.navigation.mode.is_some());
        assert!(!f.app.view.focus_editor);

        let mut f = busy_workbench(true);
        f.app.view.settings.user.persisted.insert(
            "agent.enabled".into(),
            lumen_settings_core::Value::Bool(false),
        );
        go_to(&mut f, egui::Key::Num4);
        assert!(has_keyboard(&f), "nothing opened, so nothing moved");
        assert!(f.app.view.status.contains("turned off"));
    }

    #[test]
    fn closing_the_terminal_from_the_keyboard_returns_to_the_text() {
        let mut f = busy_workbench(true);
        let ctrl = egui::Modifiers::CTRL;
        workbench_frame(&mut f, ctrl, vec![key(egui::Key::Backtick, ctrl)]);
        workbench_frame(&mut f, egui::Modifiers::NONE, Vec::new());
        assert!(!f.app.view.terminal.open);
        let text = crate::app::editor_action::text_widget_id(f.app.editor.active().unwrap().id);
        assert!(f.ctx.memory(|memory| memory.has_focus(text)));
    }

    #[test]
    fn a_pipe_run_never_takes_the_keyboard() {
        let mut f = fixture(1);
        f.run(0);
        f.frame(900.0);
        f.frame_with(900.0, vec![egui::Event::Text("zzz".into())]);
        assert!(f.fake.process(0).lock().unwrap().written.is_empty());
        assert!(
            !f.ctx.memory(|m| m.has_focus(canvas_id())),
            "a log view does not claim the terminal canvas"
        );
    }
}
