//! The strip across the top of the window: project and branch on the left, the
//! command bar button in the middle, Run, Agents and Settings on the right.
use super::{Workbench, widgets};
use crate::{
    app::{agent_hub::SessionStatus, command::Command},
    icon,
    model::display_name,
};
use eframe::egui::{self, Color32, Frame, RichText, TopBottomPanel, Vec2};

/// Height of the strip, which macOS also centres its window buttons in.
pub(crate) const HEIGHT: f32 = 46.0;
/// Space AppKit keeps for the real traffic-light buttons, in window points.
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHTS: f32 = 80.0;
/// Below these widths the chips give up their labels, then the project name.
const COMPACT_BELOW: f32 = 940.0;
const NARROW_BELOW: f32 = 640.0;
const CHIP_HEIGHT: f32 = 28.0;
const TEXT: f32 = 13.0;
const GAP: f32 = 12.0;
const COMMAND_BAR_WIDTH: f32 = 440.0;
/// The command bar button is reduced to its icon rather than drawn narrower.
const COMMAND_BAR_MIN: f32 = 90.0;
/// Most a project, branch or task name may take before it is cut.
const NAME_WIDTH: f32 = 170.0;

/// What a chip shows ahead of its label.
enum Lead {
    Nothing,
    Glyph(&'static str, Color32),
    /// Working.
    Spinner,
    /// Waiting for you.
    Lamp,
}

/// A quiet button of the top bar. It is painted by hand so the pieces keep their
/// order in the right-to-left group as well.
struct Chip<'a> {
    lead: Lead,
    label: &'a str,
    strong: bool,
    badge: Option<String>,
    caret: bool,
    enabled: bool,
    name: String,
}

impl<'a> Chip<'a> {
    fn new(lead: Lead, label: &'a str, name: impl Into<String>) -> Self {
        Self {
            lead,
            label,
            strong: false,
            badge: None,
            caret: false,
            enabled: true,
            name: name.into(),
        }
    }

    fn show(self, ui: &mut egui::Ui) -> egui::Response {
        const PAD: f32 = 8.0;
        const LEAD: f32 = 15.0;
        const SPACE: f32 = 6.0;
        let colors = super::theme::palette(ui.visuals());
        let ink = if self.enabled {
            colors.text
        } else {
            colors.disabled_fg
        };
        let font = if self.strong {
            super::theme::semibold(ui.ctx(), TEXT)
        } else {
            super::theme::medium(ui.ctx(), TEXT)
        };
        let label = (!self.label.is_empty())
            .then(|| widgets::fit_galley(ui, self.label, font, ink, NAME_WIDTH));
        let badge = self.badge.as_ref().map(|text| {
            ui.painter().layout_no_wrap(
                text.clone(),
                super::theme::medium(ui.ctx(), super::theme::META_SIZE),
                colors.text,
            )
        });
        let has_lead = !matches!(self.lead, Lead::Nothing);
        let parts = [
            has_lead.then_some(LEAD),
            label.as_ref().map(|galley| galley.size().x),
            badge.as_ref().map(|galley| galley.size().x + 10.0),
            self.caret.then_some(10.0),
        ];
        let shown = parts.iter().flatten().count();
        let width = parts.iter().flatten().sum::<f32>()
            + shown.saturating_sub(1) as f32 * SPACE
            + 2.0 * PAD;
        let sense = if self.enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        };
        let response = widgets::tool_button(ui, false, 0.0, |ui| {
            ui.allocate_exact_size(Vec2::new(width, CHIP_HEIGHT), sense)
                .1
        });
        let rect = response.rect;
        let middle = rect.center().y;
        let mut x = rect.left() + PAD;
        let lead_center = egui::pos2(x + LEAD / 2.0, middle);
        match self.lead {
            Lead::Nothing => {}
            Lead::Glyph(glyph, color) => {
                ui.painter().text(
                    lead_center,
                    egui::Align2::CENTER_CENTER,
                    glyph,
                    egui::FontId::proportional(LEAD),
                    color,
                );
            }
            Lead::Spinner => egui::Spinner::new().color(colors.info).paint_at(
                ui,
                egui::Rect::from_center_size(lead_center, Vec2::splat(12.0)),
            ),
            Lead::Lamp => widgets::lamp_dot(ui, lead_center),
        }
        if has_lead {
            x += LEAD + SPACE;
        }
        if let Some(galley) = label {
            let size = galley.size();
            ui.painter()
                .galley(egui::pos2(x, middle - size.y / 2.0), galley, ink);
            x += size.x + SPACE;
        }
        if let Some(galley) = badge {
            let size = galley.size();
            let pill = egui::Rect::from_min_size(
                egui::pos2(x, middle - 8.0),
                Vec2::new(size.x + 10.0, 16.0),
            );
            ui.painter().rect_filled(pill, 8, colors.over);
            ui.painter().galley(
                egui::pos2(pill.left() + 5.0, middle - size.y / 2.0),
                galley,
                colors.text,
            );
            x = pill.right() + SPACE;
        }
        if self.caret {
            ui.painter().text(
                egui::pos2(x + 5.0, middle),
                egui::Align2::CENTER_CENTER,
                icon::CARET_DOWN,
                egui::FontId::proportional(12.0),
                colors.muted,
            );
        }
        widgets::named(response, self.enabled, &self.name)
    }
}

/// Where the command bar button goes between the two groups: centred in the
/// window when that fits, otherwise in the space that is left.
fn command_bar_span(window: egui::Rangef, left_end: f32, right_start: f32) -> Option<(f32, f32)> {
    let (from, to) = (left_end + GAP, right_start - GAP);
    let room = to - from;
    if room < CHIP_HEIGHT {
        return None;
    }
    if room < COMMAND_BAR_MIN {
        return Some((from, from + CHIP_HEIGHT));
    }
    let width = COMMAND_BAR_WIDTH.min(room);
    let start = (window.center() - width / 2.0).clamp(from, to - width);
    Some((start, start + width))
}

impl Workbench<'_> {
    pub(crate) fn title_bar(&mut self, ctx: &egui::Context) {
        let colors = super::theme::palette(&ctx.style().visuals);
        let title = self
            .active()
            .map(|file| {
                format!(
                    "{}{} — Lumen",
                    file.name,
                    if file.dirty { " ●" } else { "" }
                )
            })
            .unwrap_or_else(|| "Lumen".into());
        if self.view.window_title != title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.view.window_title = title;
        }
        TopBottomPanel::top("top_bar")
            .exact_height(HEIGHT)
            .show_separator_line(false)
            .frame(Frame::default().fill(colors.canvas))
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), HEIGHT),
                    egui::Sense::hover(),
                );
                // The window buttons keep their size when the workbench is scaled.
                #[cfg(target_os = "macos")]
                let left_edge = if ctx.input(|input| input.viewport().fullscreen == Some(true)) {
                    rect.left() + 10.0
                } else {
                    rect.left() + TRAFFIC_LIGHTS / ctx.zoom_factor()
                };
                #[cfg(not(target_os = "macos"))]
                let left_edge = rect.left() + 10.0;
                #[cfg(target_os = "macos")]
                self.window_drag_area(ui, rect.with_min_x(left_edge));

                let right = ui.scope_builder(
                    egui::UiBuilder::new()
                        .id_salt("top_right")
                        .max_rect(egui::Rect::from_min_max(
                            egui::pos2(left_edge, rect.top()),
                            egui::pos2(rect.right() - 10.0, rect.bottom()),
                        ))
                        .layout(egui::Layout::right_to_left(egui::Align::Center)),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        self.top_right(ui, rect.width());
                        ui.cursor().right()
                    },
                );
                let right_start = right.inner;
                let left = ui.scope_builder(
                    egui::UiBuilder::new()
                        .id_salt("top_left")
                        .max_rect(egui::Rect::from_min_max(
                            egui::pos2(left_edge, rect.top()),
                            egui::pos2(right_start.max(left_edge), rect.bottom()),
                        ))
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        self.top_left(ui, rect.width());
                        ui.cursor().left()
                    },
                );
                if let Some((from, to)) = command_bar_span(rect.x_range(), left.inner, right_start)
                {
                    self.command_bar_button(
                        ui,
                        egui::Rect::from_min_max(
                            egui::pos2(from, rect.center().y - 15.0),
                            egui::pos2(to, rect.center().y + 15.0),
                        ),
                    );
                }
            });
    }

    /// Dragging the empty strip moves the window and double-clicking zooms it, as
    /// on any macOS title bar. Added first, so the controls win the hit test.
    #[cfg(target_os = "macos")]
    fn window_drag_area(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let response = ui.interact(
            rect,
            ui.id().with("window_drag"),
            egui::Sense::click_and_drag(),
        );
        if response.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if response.double_clicked() {
            let maximized = ui.input(|input| input.viewport().maximized.unwrap_or(false));
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        }
    }

    fn top_left(&mut self, ui: &mut egui::Ui, width: f32) {
        let colors = super::theme::palette(ui.visuals());
        super::welcome::paint_logo(ui, 20.0);
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        self.file_menu(ui);
        self.project_menu(ui, width);
        let branch = self.view.source_control.snapshot.as_ref().map(|snapshot| {
            let (ahead, behind) = snapshot
                .upstream
                .as_ref()
                .and_then(|upstream| upstream.ahead_behind)
                .unwrap_or((0, 0));
            (snapshot.branch.clone(), ahead, behind)
        });
        if let Some((branch, ahead, behind)) = branch {
            let mut counts = Vec::new();
            if ahead > 0 {
                counts.push(format!("↑{ahead}"));
            }
            if behind > 0 {
                counts.push(format!("↓{behind}"));
            }
            let shown = if width < COMPACT_BELOW { "" } else { &branch };
            let mut chip = Chip::new(
                Lead::Glyph(icon::GIT_BRANCH, colors.muted),
                shown,
                format!("Branch {branch}"),
            );
            chip.badge = (!counts.is_empty()).then(|| counts.join(" "));
            let response = chip.show(ui).on_hover_text(format!(
                "{branch}: {ahead} to push, {behind} to pull\nSwitch branch"
            ));
            let frame = ui.ctx().cumulative_frame_nr();
            ui.data_mut(|data| {
                data.insert_temp(egui::Id::new("branch_top_rect"), (response.rect, frame));
            });
            if response.clicked() {
                ui.data_mut(|data| data.insert_temp(egui::Id::new("branch_from_top"), true));
                self.command(Command::OpenBranchPicker);
            }
        }
        if !self.view.safety_notices.is_empty() {
            let count = self.view.safety_notices.len();
            let label = count.to_string();
            let response = Chip::new(
                Lead::Glyph(icon::WARNING, colors.warning),
                &label,
                format!("Safety warnings: {count}"),
            )
            .show(ui)
            .on_hover_text("Show recovery and save warnings");
            if response.clicked() {
                self.view.safety_details_open = true;
            }
        }
    }

    fn project_menu(&mut self, ui: &mut egui::Ui, width: f32) {
        let name = self
            .editor
            .workspace
            .as_deref()
            .map_or_else(|| "No folder".into(), display_name);
        let shown = if width < NARROW_BELOW { "" } else { &name };
        let mut chip = Chip::new(Lead::Nothing, shown, format!("Project {name}"));
        chip.strong = true;
        chip.caret = true;
        let response = chip.show(ui).on_hover_text("Open or switch project");
        let mut chosen = None;
        egui::Popup::menu(&response).show(|ui| {
            ui.set_width(260.0);
            let current = self.editor.workspace.clone();
            let recent: Vec<_> = self
                .view
                .navigation
                .recent_folders
                .iter()
                .take(8)
                .cloned()
                .collect();
            if !recent.is_empty() {
                widgets::menu_heading(ui, "Recent projects");
            }
            for folder in recent {
                let selected = current.as_ref() == Some(&folder);
                let response = widgets::selectable(ui, selected, display_name(&folder))
                    .on_hover_text(folder.display().to_string());
                if response.clicked() && !selected {
                    chosen = Some(Command::OpenRecentFolder(folder));
                }
            }
            ui.separator();
            if ui.button("Open folder…").clicked() {
                chosen = Some(Command::OpenFolder);
            }
            if ui
                .add_enabled(current.is_some(), egui::Button::new("Close folder"))
                .clicked()
            {
                chosen = Some(Command::CloseFolder);
            }
            if chosen.is_some() {
                ui.close();
            }
        });
        if let Some(command) = chosen {
            self.command(command);
        }
    }

    fn command_bar_button(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let colors = super::theme::palette(ui.visuals());
        let response = ui
            .interact(rect, ui.id().with("command_bar"), egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let (edge, ink) = if response.has_focus() {
            (colors.lamp_line, colors.text)
        } else if response.hovered() {
            (colors.float_border, colors.text)
        } else {
            (colors.border, colors.muted)
        };
        ui.painter().rect(
            rect,
            super::theme::CONTROL_RADIUS + 2,
            colors.panel,
            egui::Stroke::new(1.0_f32, edge),
            egui::StrokeKind::Inside,
        );
        let middle = rect.center().y;
        ui.painter().text(
            egui::pos2(rect.left() + 15.0, middle),
            egui::Align2::CENTER_CENTER,
            icon::MAGNIFYING_GLASS,
            egui::FontId::proportional(15.0),
            ink,
        );
        let shortcut = super::shortcut::primary("K");
        if rect.width() >= COMMAND_BAR_MIN {
            let mut end = rect.right() - 10.0;
            if rect.width() > 260.0 {
                let keys = ui.painter().text(
                    egui::pos2(end, middle),
                    egui::Align2::RIGHT_CENTER,
                    &shortcut,
                    egui::FontId::proportional(super::theme::META_SIZE),
                    colors.muted,
                );
                end = keys.left() - 8.0;
            }
            let hint = widgets::fit_galley(
                ui,
                "Search files and commands",
                egui::FontId::proportional(TEXT),
                ink,
                end - rect.left() - 28.0,
            );
            let top = middle - hint.size().y / 2.0;
            ui.painter()
                .galley(egui::pos2(rect.left() + 28.0, top), hint, ink);
        }
        let response = response.on_hover_text(format!("Search files and commands ({shortcut})"));
        if widgets::named(response, true, "Search files and commands").clicked() {
            self.command(Command::SearchEverything);
        }
    }

    /// Drawn right to left: Settings at the edge, then the bell, Agents and Run.
    fn top_right(&mut self, ui: &mut egui::Ui, width: f32) {
        let colors = super::theme::palette(ui.visuals());
        let compact = width < COMPACT_BELOW;
        let settings = Chip::new(Lead::Glyph(icon::GEAR, colors.muted), "", "Settings")
            .show(ui)
            .on_hover_text(format!("Settings ({})", super::shortcut::primary(",")));
        if settings.clicked() {
            self.command(Command::Settings);
        }
        self.notifications_chip(ui);
        if self.view.settings.boolean("agent.enabled") {
            self.agents_chip(ui, compact);
        }
        self.task_launcher(ui, compact);
    }

    /// The bell, with how many results popped up since its list was last opened.
    fn notifications_chip(&mut self, ui: &mut egui::Ui) {
        let colors = super::theme::palette(ui.visuals());
        let unread = self.view.notices.unread();
        let name = if unread == 0 {
            "Notifications".to_owned()
        } else {
            format!("Notifications: {unread} new")
        };
        let mut chip = Chip::new(Lead::Glyph(icon::BELL, colors.muted), "", &name);
        chip.badge = (unread > 0).then(|| widgets::badge_text(unread));
        let response = chip.show(ui).on_hover_text(&name);
        self.notifications_list(&response);
    }

    fn agents_chip(&mut self, ui: &mut egui::Ui, compact: bool) {
        let colors = super::theme::palette(ui.visuals());
        let (waiting, working) = self
            .view
            .native_agents
            .as_ref()
            .map_or((false, false), |hub| {
                let working = lumen_agent_core::ProviderId::ALL.iter().any(|provider| {
                    hub.provider_activity(*provider)
                        .is_some_and(|(_, status)| status == SessionStatus::Working)
                });
                (hub.any_needs_attention(), working)
            });
        let (lead, label) = if waiting {
            (Lead::Lamp, "Needs you")
        } else if working {
            (Lead::Spinner, "Working")
        } else {
            (Lead::Glyph(icon::AGENT, colors.muted), "Agents")
        };
        let shown = if compact { "" } else { label };
        let response = Chip::new(lead, shown, format!("Coding agents: {label}"))
            .show(ui)
            .on_hover_text(if waiting {
                "Go to the chat that waits for you".to_owned()
            } else {
                format!(
                    "{} the agents ({})",
                    if self.view.agents.open {
                        "Hide"
                    } else {
                        "Show"
                    },
                    super::shortcut::primary("Shift+A")
                )
            });
        if response.clicked() {
            self.command(Command::OpenAgents);
        }
    }

    /// The Run button and, beside it, the menu that chooses what it starts. While
    /// the task runs the button says so and a Stop button appears.
    fn task_launcher(&mut self, ui: &mut egui::Ui, compact: bool) {
        let colors = super::theme::palette(ui.visuals());
        let selected = self.view.tasks.selected.clone();
        let label = selected
            .as_ref()
            .and_then(|key| self.view.tasks.get(key))
            .map(|task| task.label.clone());
        let active = selected
            .as_ref()
            .and_then(|key| self.view.task_runs.active_for(key))
            .map(|run| run.id);
        let mut commands = Vec::new();
        ui.spacing_mut().item_spacing.x = 0.0;
        let mut menu_chip = Chip::new(Lead::Nothing, "", "Choose the task to run");
        menu_chip.caret = true;
        let menu = menu_chip.show(ui).on_hover_text("Choose the task to run");
        // The catalog is otherwise only read while the sidebar shows it.
        if menu.clicked() {
            commands.push(Command::RefreshTasks);
        }
        egui::Popup::menu(&menu).show(|ui| {
            ui.set_width(260.0);
            super::task_launcher::task_menu(ui, &self.view.tasks, selected.as_ref(), &mut commands);
        });
        if let Some(run) = active {
            let stop = Chip::new(
                Lead::Glyph(icon::STOP, colors.error),
                "",
                "Stop selected task",
            )
            .show(ui)
            .on_hover_text("Stop the selected task");
            if stop.clicked() {
                commands.push(Command::StopTaskRun(run));
            }
        }
        let (lead, text) = match (&label, active) {
            (_, Some(_)) => (Lead::Spinner, "Running"),
            (Some(name), None) => (Lead::Glyph(icon::PLAY, colors.success), name.as_str()),
            (None, None) => (Lead::Glyph(icon::PLAY, colors.disabled_fg), "No task"),
        };
        let mut chip = Chip::new(lead, if compact { "" } else { text }, "Run selected task");
        chip.enabled = label.is_some() && active.is_none();
        let response = chip.show(ui).on_hover_text(match (&label, active) {
            (Some(name), Some(_)) => format!("'{name}' is running"),
            (Some(name), None) => format!("Run task '{name}'"),
            (None, _) => "Choose a task to run first".into(),
        });
        if response.clicked() {
            commands.push(Command::RunSelectedTask);
        }
        for command in commands {
            self.command(command);
        }
    }

    /// Show or hide the sidebar and the bottom panel, at the end of the status line.
    pub(super) fn panel_toggles(&mut self, ui: &mut egui::Ui) {
        let colors = super::theme::palette(ui.visuals());
        let bottom = self.view.terminal.open
            || self.view.output.open
            || self.view.problems.open
            || self.view.task_runs.tests_open
            || (self.view.task_runs.panel_open && self.view.task_runs.selected_run().is_some());
        for (glyph, shown, name, command) in [
            (
                icon::PANEL_BOTTOM,
                bottom,
                "Bottom Panel",
                Command::ToggleBottomPanel,
            ),
            (
                icon::SIDEBAR_LEFT,
                self.view.sidebar_visible,
                "Sidebar",
                Command::ToggleSidebar,
            ),
        ] {
            let ink = if shown {
                colors.lamp_text
            } else {
                colors.muted
            };
            let response = widgets::tool_button(ui, false, 0.0, |ui| {
                ui.add(
                    egui::Button::new(RichText::new(glyph).size(14.0).color(ink))
                        .fill(Color32::TRANSPARENT)
                        .stroke(egui::Stroke::NONE)
                        .min_size(Vec2::new(26.0, 22.0)),
                )
            })
            .on_hover_text(format!("{} {name}", if shown { "Hide" } else { "Show" }));
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::Checkbox,
                    true,
                    shown,
                    format!("Toggle {name}"),
                )
            });
            if response.clicked() {
                self.command(command);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{
        LumenApp,
        task_catalog::{ScopeState, ScopeTasks},
    };
    use crate::services::source_control::{GitSnapshot, GitUpstream};
    use lumen_task_core::{Scope, TaskKey};

    fn app_with_task() -> LumenApp {
        let mut app = LumenApp::default();
        let file = lumen_task_core::parse(
            "schema_version = 1\n[[tasks]]\nid = 'build'\ntype = 'shell'\nlabel = 'Build app'\ncommand = 'true'\n",
        )
        .unwrap_or_else(|issues| panic!("{issues:?}"));
        app.view.tasks.workspace = ScopeTasks {
            path: None,
            state: ScopeState::Loaded {
                tasks: file.tasks,
                text: String::new(),
            },
        };
        app
    }

    fn context() -> egui::Context {
        let ctx = egui::Context::default();
        crate::ui::theme::configure_ui(&ctx);
        ctx.enable_accesskit();
        ctx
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
                    egui::vec2(width, 500.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                app.render_component(ctx, |workbench| workbench.title_bar(ctx));
                app.render_component(ctx, |workbench| workbench.status_bar(ctx));
            },
        )
    }

    /// Spoken name and bounds of every named control.
    fn controls(output: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
        output
            .platform_output
            .accesskit_update
            .iter()
            .flat_map(|update| update.nodes.iter())
            .filter_map(|(_, node)| {
                let bounds = node.bounds()?;
                let rect = egui::Rect::from_min_max(
                    egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
                    egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
                );
                Some((node.label()?.to_owned(), rect))
            })
            .collect()
    }

    fn click(app: &mut LumenApp, ctx: &egui::Context, name: &str) {
        let output = frame(app, ctx, 1200.0, vec![]);
        let pos = controls(&output)
            .into_iter()
            .find(|(label, _)| label.starts_with(name))
            .unwrap_or_else(|| panic!("{name} is drawn: {:?}", controls(&output)))
            .1
            .center();
        for pressed in [true, false] {
            let button = egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(
                app,
                ctx,
                1200.0,
                vec![egui::Event::PointerMoved(pos), button],
            );
        }
    }

    fn texts(output: &egui::FullOutput) -> String {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.job.text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("|")
    }

    fn glyph_color(output: &egui::FullOutput, glyph: &str) -> Option<Color32> {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == glyph => {
                text.galley.job.sections.first().map(|s| s.format.color)
            }
            _ => None,
        })
    }

    fn snapshot() -> GitSnapshot {
        GitSnapshot {
            branch: "feature/a-rather-long-branch-name".into(),
            upstream: Some(GitUpstream {
                name: "origin/feature".into(),
                ahead_behind: Some((2, 1)),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn controls_never_overlap_or_leave_the_window_at_any_width() {
        for width in [480.0_f32, 640.0, 860.0, 1060.0, 1440.0] {
            let ctx = context();
            let mut app = app_with_task();
            app.view.tasks.selected = Some(TaskKey::new(Scope::Workspace, "build"));
            app.editor.workspace = Some("/work/a-project-with-a-long-name".into());
            app.view.source_control.snapshot = Some(snapshot());
            for n in 0..120 {
                let text = format!("Error {n}");
                app.view
                    .notices
                    .post(crate::app::notices::Severity::Error, text, 0.0);
            }
            frame(&mut app, &ctx, width, vec![]);
            let output = frame(&mut app, &ctx, width, vec![]);
            let mut bar: Vec<_> = controls(&output)
                .into_iter()
                .filter(|(_, rect)| rect.bottom() <= HEIGHT)
                .collect();
            bar.sort_by(|a, b| a.1.left().total_cmp(&b.1.left()));
            assert!(bar.len() >= 7, "{width}: {bar:?}");
            for pair in bar.windows(2) {
                assert!(
                    pair[0].1.right() <= pair[1].1.left() + 0.5,
                    "{width}: {pair:?}"
                );
            }
            assert!(bar.last().unwrap().1.right() <= width, "{width}");
        }
    }

    #[test]
    fn the_branch_shows_what_is_ahead_and_behind_and_keeps_counts_when_narrow() {
        let ctx = context();
        let mut app = LumenApp::default();
        assert!(!texts(&frame(&mut app, &ctx, 1200.0, vec![])).contains('↑'));
        app.view.source_control.snapshot = Some(snapshot());
        let wide = texts(&frame(&mut app, &ctx, 1200.0, vec![]));
        assert!(wide.contains("feature/a-rather"), "{wide}");
        assert!(wide.contains("↑2 ↓1"), "{wide}");
        let narrow = texts(&frame(&mut app, &ctx, 700.0, vec![]));
        assert!(!narrow.contains("feature/a-rather"), "{narrow}");
        assert!(narrow.contains("↑2 ↓1"), "{narrow}");
    }

    #[test]
    fn run_names_the_selected_task_and_is_neutral_without_one() {
        let ctx = context();
        let mut app = app_with_task();
        let colors = super::super::theme::Theme::Dark.palette();
        let output = frame(&mut app, &ctx, 1200.0, vec![]);
        assert!(texts(&output).contains("No task"));
        assert_eq!(glyph_color(&output, icon::PLAY), Some(colors.disabled_fg));
        assert_eq!(glyph_color(&output, icon::STOP), None, "nothing to stop");
        app.view.tasks.selected = Some(TaskKey::new(Scope::Workspace, "build"));
        let output = frame(&mut app, &ctx, 1200.0, vec![]);
        assert!(texts(&output).contains("Build app"));
        assert_eq!(glyph_color(&output, icon::PLAY), Some(colors.success));
    }

    #[test]
    fn icon_only_controls_have_spoken_names() {
        let ctx = context();
        let mut app = app_with_task();
        app.view.source_control.snapshot = Some(snapshot());
        let output = frame(&mut app, &ctx, 700.0, vec![]);
        let names: Vec<String> = controls(&output)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        for name in [
            "Project No folder",
            "Branch feature/a-rather-long-branch-name",
            "Search files and commands",
            "Run selected task",
            "Choose the task to run",
            "Coding agents: Agents",
            "Notifications",
            "Settings",
            "Toggle Sidebar",
            "Toggle Bottom Panel",
        ] {
            assert!(names.iter().any(|known| known == name), "{name}: {names:?}");
        }
    }

    #[test]
    fn status_toggles_hide_and_show_their_panels() {
        let ctx = context();
        let mut app = LumenApp::default();
        app.view.output.open = true;
        app.view.sidebar_visible = true;
        click(&mut app, &ctx, "Toggle Bottom Panel");
        assert!(!app.view.output.open);
        click(&mut app, &ctx, "Toggle Bottom Panel");
        assert!(app.view.output.open, "the last view comes back");
        click(&mut app, &ctx, "Toggle Sidebar");
        assert!(!app.view.sidebar_visible);
    }

    #[test]
    fn the_command_bar_button_opens_the_palette() {
        let ctx = context();
        let mut app = LumenApp::default();
        click(&mut app, &ctx, "Search files and commands");
        assert_eq!(
            app.view.navigation.mode,
            Some(crate::app::view_state::NavigationMode::CommandBar)
        );
    }

    #[test]
    fn safety_warnings_have_a_button_that_opens_their_details() {
        let ctx = context();
        let mut app = LumenApp::default();
        app.view.safety_notices.push("Recovered a file".into());
        click(&mut app, &ctx, "Safety warnings: 1");
        assert!(app.view.safety_details_open);
    }

    #[test]
    fn the_terminal_starts_in_the_home_directory_without_a_folder() {
        let ctx = context();
        let mut app = LumenApp::default();
        app.execute(Command::ToggleTerminal, &ctx);
        assert!(app.view.terminal.open, "terminal opens with no folder");
        assert!(
            app.view.status.contains(
                &crate::services::terminal::default_working_directory()
                    .display()
                    .to_string()
            ) || app.view.terminal.error.is_some(),
            "started in the user directory: {}",
            app.view.status
        );
        app.close_terminal();
    }

    #[test]
    fn the_agents_button_toggles_the_panel_and_goes_away_with_agents_off() {
        let ctx = context();
        let mut app = LumenApp::default();
        click(&mut app, &ctx, "Coding agents");
        assert!(app.view.agents.open);
        click(&mut app, &ctx, "Coding agents");
        assert!(!app.view.agents.open);
        app.view.settings.user.persisted.insert(
            "agent.enabled".into(),
            lumen_settings_core::Value::Bool(false),
        );
        let output = frame(&mut app, &ctx, 1200.0, vec![]);
        assert!(!texts(&output).contains("Agents"));
        app.execute(Command::ToggleAgentPanel, &ctx);
        assert!(!app.view.agents.open);
        assert!(app.view.status.contains("turned off"));
    }
}
