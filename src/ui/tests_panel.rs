//! The Tests panel: one square per test of the latest `cargo test` run, and each
//! failure with its message. It shows what the run reported; opening a failure is
//! a typed command that finds the file again when it is pressed.
use super::{
    Workbench,
    bottom_tabs::{ActiveBottom, as_panel_tabs},
    theme::{self, Palette},
    widgets::{HeaderAction, fit_galley, paint_row, tabbed_panel_header},
};
use crate::{
    app::{command::Command, task_runs::TaskRun},
    icon,
};
use eframe::egui::{self, FontId, RichText, ScrollArea, Stroke, TopBottomPanel, Vec2};
use lumen_task_core::{Scope, TaskKey, TestReport, TestStatus};
use std::time::Instant;

const SQUARE: f32 = 11.0;
const STEP: f32 = SQUARE + 3.0;
const MAX_SQUARES: usize = 20_000;
const FAILURE_HEIGHT: f32 = 44.0;
/// From this width the failures sit beside the squares instead of above them.
const SIDE_BY_SIDE: f32 = 760.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Square {
    program: usize,
    /// `None` when only the program's totals mention it.
    case: Option<usize>,
    /// `None` while there is no result.
    status: Option<TestStatus>,
}

fn squares(report: &TestReport) -> Vec<Square> {
    let mut squares = Vec::new();
    for (program, tests) in report.programs().iter().enumerate() {
        let mut unnamed = tests.counts();
        for (case, test) in tests.cases.iter().enumerate() {
            let left = match test.status {
                TestStatus::Passed => &mut unnamed.passed,
                TestStatus::Failed => &mut unnamed.failed,
                TestStatus::Ignored => &mut unnamed.ignored,
            };
            *left = left.saturating_sub(1);
            squares.push(Square {
                program,
                case: Some(case),
                status: Some(test.status),
            });
        }
        for (count, status) in [
            (unnamed.passed, Some(TestStatus::Passed)),
            (unnamed.failed, Some(TestStatus::Failed)),
            (unnamed.ignored, Some(TestStatus::Ignored)),
            (tests.waiting(), None),
        ] {
            let room = MAX_SQUARES.saturating_sub(squares.len());
            squares.extend(std::iter::repeat_n(
                Square {
                    program,
                    case: None,
                    status,
                },
                count.min(room),
            ));
        }
    }
    squares
}

/// "3 failed, 4 passed, 1 ignored", or how far a run is.
fn summary(report: &TestReport, active: bool) -> String {
    let counts = report.counts();
    let waiting = report.waiting();
    let mut parts = Vec::new();
    if counts.failed > 0 {
        parts.push(format!("{} failed", counts.failed));
    }
    parts.push(format!("{} passed", counts.passed));
    if counts.ignored > 0 {
        parts.push(format!("{} ignored", counts.ignored));
    }
    let results = parts.join(", ");
    if active {
        let total = counts.total() + waiting;
        format!("{} of {total} so far: {results}", counts.total())
    } else if waiting > 0 {
        format!("{results}, {waiting} did not finish")
    } else {
        results
    }
}

impl Workbench<'_> {
    pub(crate) fn tests_panel(&mut self, ctx: &egui::Context) {
        if !self.view.task_runs.tests_open {
            return;
        }
        let colors = theme::palette(&ctx.style().visuals);
        let entries = self.bottom_tab_entries(ActiveBottom::Tests);
        let mut commands = Vec::new();
        TopBottomPanel::bottom("terminal")
            .default_height(220.0)
            .height_range(120.0..=520.0)
            .resizable(true)
            .show_separator_line(self.view.settings.boolean("terminal.panel_divider"))
            .frame(super::widgets::canvas(ctx))
            .show(ctx, |ui| {
                super::widgets::pane(ui, colors.panel, |ui| {
                    ui.set_min_size(ui.available_size());
                    ui.set_min_height(ui.available_height());
                    let run = self.view.task_runs.tests_run();
                    let can_ask = self.view.can_ask_agent();
                    let mut actions = Vec::new();
                    if let Some(run) = run {
                        let (glyph, tooltip, command) = if run.is_active() {
                            (icon::STOP, "Stop these tests", Command::StopTaskRun(run.id))
                        } else {
                            let again = Command::RestartTaskRun(run.id);
                            (icon::REFRESH, "Run these tests again", again)
                        };
                        actions.push(HeaderAction {
                            glyph,
                            tooltip,
                            command,
                            enabled: true,
                        });
                        actions.push(HeaderAction {
                            glyph: icon::OUTPUT,
                            tooltip: "Show the full output",
                            command: Command::ShowTaskRun(run.id),
                            enabled: true,
                        });
                    }
                    actions.push(HeaderAction {
                        glyph: icon::X,
                        tooltip: "Close Tests",
                        command: Command::CloseTests,
                        enabled: true,
                    });
                    let tabs = as_panel_tabs(&entries);
                    commands.extend(tabbed_panel_header(ui, &tabs, &actions));
                    egui::Frame::NONE
                        .inner_margin(egui::Margin::symmetric(10, 0))
                        .show(ui, |ui| match run {
                            Some(run) => report_view(ui, run, can_ask, &colors, &mut commands),
                            None => commands.extend(self.no_tests(ui, &colors)),
                        });
                });
            });
        for command in commands {
            self.command(command);
        }
    }

    /// Nothing to show yet: say what will, and offer the project's test task.
    fn no_tests(&self, ui: &mut egui::Ui, colors: &Palette) -> Option<Command> {
        ui.add_space(12.0);
        ui.label(RichText::new("No test run yet").font(theme::semibold(ui.ctx(), 13.0)));
        ui.label(
            RichText::new("Run a task that calls cargo test, and each test shows up as a square.")
                .size(theme::META_SIZE)
                .color(colors.muted),
        );
        let (key, label) = [Scope::Workspace, Scope::User]
            .into_iter()
            .find_map(|scope| {
                let tasks = self.view.tasks.tasks(scope);
                let task = tasks.iter().find(|t| t.group.as_deref() == Some("test"))?;
                Some((TaskKey::new(scope, &task.id), &task.label))
            })?;
        ui.add_space(6.0);
        ui.button(format!("{}  {label}", icon::PLAY))
            .clicked()
            .then_some(Command::RunTask(key))
    }
}

fn report_view(
    ui: &mut egui::Ui,
    run: &TaskRun,
    can_ask: bool,
    colors: &Palette,
    commands: &mut Vec<Command>,
) {
    let report = &run.tests;
    ui.horizontal(|ui| {
        if run.is_active() {
            ui.add(egui::Spinner::new().size(12.0).color(colors.info));
        }
        let counts = report.counts();
        let color = if counts.failed > 0 {
            colors.error
        } else if run.is_active() || report.waiting() > 0 {
            colors.text
        } else {
            colors.success
        };
        ui.label(
            RichText::new(summary(report, run.is_active()))
                .font(theme::semibold(ui.ctx(), 13.0))
                .color(color),
        );
        let seconds = run.elapsed(Instant::now()).as_secs();
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if can_ask && run.failed() && super::widgets::ask_to_fix_button(ui) {
                commands.push(Command::AskToFix(run.id));
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "{} · {:02}:{:02}",
                            run.command_line,
                            seconds / 60,
                            seconds % 60
                        ))
                        .size(theme::META_SIZE)
                        .color(colors.muted),
                    )
                    .truncate(),
                );
            });
        });
    });
    ui.add_space(4.0);
    let failures = !report.failures().is_empty();
    if failures && ui.available_width() >= SIDE_BY_SIDE {
        ui.columns(2, |columns| {
            ScrollArea::vertical()
                .id_salt("test_squares")
                .auto_shrink(false)
                .show(&mut columns[0], |ui| grid(ui, run, colors, commands));
            ScrollArea::vertical()
                .id_salt("test_failures")
                .auto_shrink(false)
                .show(&mut columns[1], |ui| {
                    failure_list(ui, run, colors, commands)
                });
        });
        return;
    }
    ScrollArea::vertical()
        .id_salt("tests_scroll")
        .auto_shrink(false)
        .show(ui, |ui| {
            if failures {
                failure_list(ui, run, colors, commands);
                ui.add_space(8.0);
            }
            grid(ui, run, colors, commands);
        });
}

fn failure_of(report: &TestReport, square: Square) -> Option<usize> {
    let name = &report.programs()[square.program].cases[square.case?].name;
    report
        .failures()
        .iter()
        .position(|failure| failure.program == square.program && failure.name == *name)
}

/// The squares are one picture: pointing at one names it, a failed one opens. The
/// failure list next to it does the same from the keyboard.
fn grid(ui: &mut egui::Ui, run: &TaskRun, colors: &Palette, commands: &mut Vec<Command>) {
    let report = &run.tests;
    let squares = squares(report);
    let columns = ((ui.available_width() + STEP - SQUARE) / STEP)
        .floor()
        .max(1.0) as usize;
    let rows = squares.len().div_ceil(columns);
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), rows as f32 * STEP),
        egui::Sense::click(),
    );
    response.widget_info(|| {
        let text = summary(report, run.is_active());
        egui::WidgetInfo::labeled(egui::WidgetType::Other, true, format!("Tests: {text}"))
    });
    let visible = rect.intersect(ui.clip_rect());
    if visible.is_negative() {
        return;
    }
    let first = ((visible.top() - rect.top()) / STEP).floor().max(0.0) as usize;
    let last = ((visible.bottom() - rect.top()) / STEP).ceil().max(0.0) as usize;
    let shown = first * columns..(last * columns).min(squares.len());
    for index in shown {
        let corner =
            rect.min + Vec2::new((index % columns) as f32, (index / columns) as f32) * STEP;
        let at = egui::Rect::from_min_size(corner, Vec2::splat(SQUARE));
        let outline = |color| {
            let stroke = Stroke::new(1.0_f32, color);
            ui.painter()
                .rect_stroke(at, 3, stroke, egui::StrokeKind::Inside);
        };
        // Shape as well as color tells them apart: only results are filled.
        match squares[index].status {
            Some(TestStatus::Passed) => {
                ui.painter().rect_filled(at, 3, colors.success);
            }
            Some(TestStatus::Failed) => {
                ui.painter().rect_filled(at, 3, colors.error);
                let cross = Stroke::new(1.5_f32, colors.panel);
                let inner = at.shrink(3.0);
                for ends in [
                    [inner.left_top(), inner.right_bottom()],
                    [inner.right_top(), inner.left_bottom()],
                ] {
                    ui.painter().line_segment(ends, cross);
                }
            }
            Some(TestStatus::Ignored) => outline(colors.muted),
            None => {
                ui.painter().rect_filled(at, 3, colors.over);
            }
        }
    }
    let Some(pointer) = response.hover_pos() else {
        return;
    };
    let cell = (pointer - rect.min) / STEP;
    let index = cell.y as usize * columns + cell.x as usize;
    let Some(&square) = squares
        .get(index)
        .filter(|_| (cell.x as usize) < columns && cell.x.fract() * STEP <= SQUARE)
    else {
        return;
    };
    let state = match square.status {
        Some(TestStatus::Passed) => "passed",
        Some(TestStatus::Failed) => "failed",
        Some(TestStatus::Ignored) => "ignored",
        None if run.is_active() => "waiting",
        None => "did not finish",
    };
    let program = &report.programs()[square.program];
    let name = square
        .case
        .map_or("One test", |case| program.cases[case].name.as_str());
    let mut text = format!("{name}: {state}");
    if let Some(label) = report.label(square.program) {
        text.push_str(&format!("\n{label}"));
    }
    let failure = failure_of(report, square);
    let response = response.on_hover_text_at_pointer(text);
    if let Some(failure) = failure {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        if response.clicked() {
            commands.push(Command::OpenTestFailure(run.id, failure));
        }
    }
}

fn failure_list(ui: &mut egui::Ui, run: &TaskRun, colors: &Palette, commands: &mut Vec<Command>) {
    for (index, failure) in run.tests.failures().iter().enumerate() {
        let (rect, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), FAILURE_HEIGHT),
            egui::Sense::click(),
        );
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let place = failure
            .location
            .as_ref()
            .map(|at| format!("{}:{}", at.path, at.line));
        let first_line = failure.message.lines().next().unwrap_or_default();
        response.widget_info(|| {
            let text = format!("{} failed: {first_line}", failure.name);
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, text)
        });
        let hovered = response.hovered();
        paint_row(ui, rect, false, hovered, response.has_focus());
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        let mark = painter.text(
            egui::pos2(rect.left() + 8.0, rect.top() + 14.0),
            egui::Align2::LEFT_CENTER,
            icon::ERROR,
            FontId::proportional(13.0),
            colors.error,
        );
        let left = mark.right() + 7.0;
        let mut right = rect.right() - 8.0;
        if let Some(place) = &place {
            let room = (rect.width() * 0.45).max(0.0);
            let font = FontId::proportional(theme::META_SIZE);
            let galley = fit_galley(ui, place, font, colors.muted, room);
            right -= galley.size().x;
            let at = egui::pos2(right, rect.top() + 14.0 - galley.size().y / 2.0);
            painter.galley(at, galley, colors.muted);
            right -= 10.0;
        }
        for (text, font, color, y, end) in [
            (
                failure.name.as_str(),
                theme::medium(ui.ctx(), 13.0),
                colors.text,
                14.0,
                right,
            ),
            (
                first_line,
                FontId::proportional(theme::META_SIZE),
                colors.muted,
                31.0,
                rect.right() - 8.0,
            ),
        ] {
            let galley = fit_galley(ui, text, font, color, (end - left).max(0.0));
            let at = egui::pos2(left, rect.top() + y - galley.size().y / 2.0);
            painter.galley(at, galley, color);
        }
        let help = if place.is_some() {
            "Click to open the line"
        } else {
            "Click to show the output"
        };
        let response = response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(format!("{}\n{help}", failure.message));
        if response.clicked() {
            commands.push(Command::OpenTestFailure(run.id, index));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(text: &str) -> TestReport {
        let mut report = TestReport::default();
        text.lines().for_each(|line| report.feed_line(line));
        report
    }

    #[test]
    fn there_is_a_square_for_every_test_named_or_not() {
        let quiet = report(include_str!(
            "../../crates/task-core/src/fixtures/cargo_test_quiet.txt"
        ));
        let squares = squares(&quiet);
        let count = |status| squares.iter().filter(|s| s.status == status).count();
        assert_eq!(squares.len(), 5);
        assert_eq!(count(Some(TestStatus::Failed)), 3);
        assert_eq!(count(Some(TestStatus::Passed)), 1);
        assert_eq!(failure_of(&quiet, squares[0]), Some(0));
        assert_eq!(failure_of(&quiet, squares[4]), None);
        let absurd = report("running 4000000000 tests");
        assert_eq!(super::squares(&absurd).len(), MAX_SQUARES);
    }

    #[test]
    fn the_summary_says_how_far_a_run_is_and_what_never_finished() {
        let cut = report("running 3 tests\ntest a ... ok\ntest b ... FAILED");
        assert_eq!(summary(&cut, true), "2 of 3 so far: 1 failed, 1 passed");
        assert_eq!(summary(&cut, false), "1 failed, 1 passed, 1 did not finish");
    }

    fn draw(app: &mut crate::app::LumenApp, ctx: &egui::Context, width: f32) -> egui::FullOutput {
        let mut output = None;
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 600.0),
                )),
                ..Default::default()
            };
            output = Some(ctx.run(input, |ctx| {
                app.render_component(ctx, |workbench| workbench.tests_panel(ctx));
            }));
        }
        output.unwrap()
    }

    #[test]
    fn an_empty_panel_offers_the_test_task_and_stays_inside_narrow_windows() {
        let ctx = egui::Context::default();
        theme::configure_ui(&ctx);
        let mut app = crate::app::LumenApp::default();
        app.view.task_runs.tests_open = true;
        let mut task =
            lumen_task_core::TaskDef::new("t", "Run tests", lumen_task_core::TaskKind::Process);
        task.group = Some("test".into());
        app.view.tasks.workspace.state = crate::app::task_catalog::ScopeState::Loaded {
            tasks: vec![task],
            text: String::new(),
        };
        for width in [480.0, 1200.0] {
            let output = draw(&mut app, &ctx, width);
            let texts: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some((
                        text.galley.text().to_owned(),
                        text.pos.x + text.galley.size().x,
                    )),
                    _ => None,
                })
                .collect();
            for needle in ["No test run yet", "Run tests"] {
                let found = texts.iter().find(|(text, _)| text.contains(needle));
                let (_, right) = found.unwrap_or_else(|| panic!("{needle}: {texts:?}"));
                assert!(*right <= width, "{needle} at {right} of {width}");
            }
        }
    }
}
