//! What is running right now, at the start of the status line, and the list it
//! opens with Stop for whatever can be stopped.
use super::{Workbench, widgets};
use crate::{
    app::{
        agent_hub::SessionStatus,
        command::Command,
        task_runs::Readiness,
        view_state::{GitOp, LanguageServerStatus},
    },
    icon,
};
use eframe::egui::{self, RichText};

const TEXT: f32 = 12.0;
const LIST_WIDTH: f32 = 280.0;

/// One piece of running work.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Work {
    pub(super) label: String,
    /// `None` when it cannot be stopped from here.
    stop: Option<Command>,
    /// Opens it, where there is something to show.
    show: Option<Command>,
    /// Working towards an end, unlike a service that is simply up.
    busy: bool,
}

impl Work {
    fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            stop: None,
            show: None,
            busy: true,
        }
    }
}

impl Workbench<'_> {
    /// Everything running, the most relevant first.
    pub(super) fn running_work(&self) -> Vec<Work> {
        let mut work = Vec::new();
        let source = &self.view.source_control;
        if source.loading
            && let Some(op) = source.active_op
        {
            work.push(Work {
                show: Some(Command::ActivateActivity(
                    crate::app::view_state::Activity::SourceControl,
                )),
                ..Work::new(format!("{}…", GitOp::progress(op)))
            });
        }
        let runs = &self.view.task_runs;
        for run in runs.runs() {
            // A group is one piece of work; its members are in its own tab.
            if !run.is_active() || runs.parent_label(run.id).is_some() {
                continue;
            }
            work.push(Work {
                stop: Some(Command::StopTaskRun(run.id)),
                show: Some(Command::ShowTaskRun(run.id)),
                busy: run.readiness != Readiness::Ready,
                ..Work::new(format!("Running {}", run.label))
            });
        }
        if self.view.workspace_search.running {
            work.push(Work {
                stop: Some(Command::CancelWorkspaceSearch),
                show: Some(Command::ShowWorkspaceSearch),
                ..Work::new("Searching files")
            });
        }
        if let Some(hub) = &self.view.native_agents {
            for provider in lumen_agent_core::ProviderId::ALL {
                if let Some((session, SessionStatus::Working)) = hub.provider_activity(provider) {
                    work.push(Work {
                        stop: Some(Command::ChatStop(session.id)),
                        show: Some(Command::OpenChat(session.id)),
                        ..Work::new(format!("{} is working", provider.label()))
                    });
                }
            }
        }
        if let Some(LanguageServerStatus::Starting(name)) = &self.view.language_server_status {
            work.push(Work::new(format!("Starting {name}")));
        }
        work
    }

    /// The status line's entry for running work, shortened to its icon when
    /// `label` is false. Draws nothing while nothing runs.
    pub(super) fn running_work_item(&mut self, ui: &mut egui::Ui, work: &[Work], label: bool) {
        let Some(first) = work.first() else {
            return;
        };
        let colors = super::theme::palette(ui.visuals());
        let busy = work.iter().any(|item| item.busy);
        let mut text = if label {
            first.label.clone()
        } else {
            String::new()
        };
        if work.len() > 1 && label {
            text.push_str(&format!("  +{}", work.len() - 1));
        }
        let response = widgets::status_item(ui, |ui| {
            let inner = ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if busy {
                    ui.add(egui::Spinner::new().size(12.0).color(colors.info));
                } else {
                    ui.label(RichText::new(icon::PLAY).size(TEXT).color(colors.info));
                }
                if label {
                    ui.add(
                        egui::Label::new(RichText::new(&text).size(TEXT).color(colors.text))
                            .selectable(false)
                            .truncate(),
                    );
                }
            });
            ui.interact(
                inner.response.rect,
                ui.id().with("running_work"),
                egui::Sense::click(),
            )
        });
        let names = work
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let response = widgets::named(
            response.on_hover_text(names),
            true,
            &format!("Running work: {}", work.len()),
        );
        let mut chosen = None;
        egui::Popup::menu(&response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(LIST_WIDTH);
                widgets::menu_heading(ui, "Running now");
                for item in work {
                    if let Some(command) = work_row(ui, item) {
                        chosen = Some(command);
                    }
                }
                if chosen.is_some() {
                    ui.close();
                }
            });
        if let Some(command) = chosen {
            self.command(command);
        }
    }
}

fn work_row(ui: &mut egui::Ui, item: &Work) -> Option<Command> {
    let colors = super::theme::palette(ui.visuals());
    let mut chosen = None;
    ui.horizontal(|ui| {
        ui.set_min_height(26.0);
        if item.busy {
            ui.add(egui::Spinner::new().size(12.0).color(colors.info));
        } else {
            ui.label(RichText::new(icon::PLAY).size(TEXT).color(colors.info));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(command) = &item.stop {
                let stop = ui
                    .add(egui::Button::new(icon::STOP).frame(false))
                    .on_hover_text("Stop");
                if widgets::named(stop, true, &format!("Stop: {}", item.label)).clicked() {
                    chosen = Some(command.clone());
                }
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let text = RichText::new(&item.label).color(colors.text);
                match &item.show {
                    Some(command) => {
                        let open = ui
                            .add(egui::Button::new(text).frame(false).truncate())
                            .on_hover_text("Show");
                        if open.clicked() {
                            chosen = Some(command.clone());
                        }
                    }
                    None => {
                        ui.add(egui::Label::new(text).truncate());
                    }
                }
            });
        });
    });
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::LumenApp;

    fn work(app: &mut LumenApp) -> Vec<Work> {
        let mut found = Vec::new();
        app.render_component(&egui::Context::default(), |workbench| {
            found = workbench.running_work();
        });
        found
    }

    #[test]
    fn nothing_is_listed_at_rest_and_each_job_says_whether_it_can_be_stopped() {
        let mut app = LumenApp::default();
        assert!(work(&mut app).is_empty());
        // A plain status read is not work anyone started.
        app.view.source_control.loading = true;
        assert!(work(&mut app).is_empty());
        app.view.source_control.active_op = Some(GitOp::Push);
        app.view.workspace_search.running = true;
        app.view.language_server_status = Some(LanguageServerStatus::Starting("gopls".into()));
        let found = work(&mut app);
        let labels: Vec<_> = found.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(labels, ["Pushing…", "Searching files", "Starting gopls"]);
        assert_eq!(found[0].stop, None, "a push cannot be stopped");
        assert_eq!(found[1].stop, Some(Command::CancelWorkspaceSearch));
    }
}
