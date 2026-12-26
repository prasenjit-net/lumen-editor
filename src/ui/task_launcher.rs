//! The menu that picks which task the Run button starts. It shares the Tasks
//! view's selection, so a task picked in either place shows in the other.
use super::widgets;
use crate::app::command::Command;
use eframe::egui::{self, RichText};
use lumen_task_core::{Scope, TaskKey};

/// The dropdown body: tasks grouped by scope, the selected one marked.
pub(super) fn task_menu(
    ui: &mut egui::Ui,
    catalog: &crate::app::task_catalog::TaskCatalog,
    selected: Option<&TaskKey>,
    commands: &mut Vec<Command>,
) {
    let colors = crate::ui::theme::palette(ui.visuals());
    let mut any = false;
    for scope in [Scope::Workspace, Scope::User] {
        let tasks = catalog.tasks(scope);
        if tasks.is_empty() {
            continue;
        }
        any = true;
        widgets::menu_heading(ui, &format!("{} tasks", scope.label()));
        for task in tasks {
            let key = TaskKey::new(scope, &task.id);
            let mut response = widgets::selectable(ui, selected == Some(&key), &task.label);
            if let Some(detail) = &task.detail {
                response = response.on_hover_text(detail);
            }
            if response.clicked() {
                commands.push(Command::SelectTask(key));
                ui.close();
            }
        }
    }
    if !any {
        ui.label(RichText::new("No tasks defined").color(colors.muted));
    }
}
