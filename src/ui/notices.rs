//! Toasts for results worth acting on, and the notifications list under the
//! bell. `app/notices.rs` decides what pops up; routine results stay in the
//! status line (`chrome.rs`).
use super::Workbench;
use super::widgets;
use crate::{
    app::{
        command::Command,
        notices::{Notice, Severity},
    },
    icon,
};
use eframe::egui::{self, RichText, ScrollArea};

/// Width of a toast's text column.
const TEXT_WIDTH: f32 = 290.0;
/// Seconds a toast takes to fade in.
const FADE_IN_SECS: f32 = 0.18;
/// Space kept above the toasts: the top bar and the editor's tabs.
const TOP_OFFSET: f32 = super::top_bar::HEIGHT + 38.0;
const LIST_WIDTH: f32 = 330.0;
const LIST_HEIGHT: f32 = 420.0;

pub(crate) fn glyph(severity: Severity) -> Option<&'static str> {
    match severity {
        Severity::Error => Some(icon::ERROR),
        Severity::Warning => Some(icon::WARNING),
        Severity::Success => Some(icon::CHECK),
        Severity::Info => None,
    }
}

/// What the user did to a toast this frame.
#[derive(Default)]
struct ToastAction {
    dismissed: bool,
    /// It is pointed at or has keyboard focus, so it must not leave.
    held: bool,
    command: Option<Command>,
}

/// Opacity of a toast `age` seconds after it was posted: it fades in over a
/// moment, or is simply there when motion is reduced.
fn fade_in(ctx: &egui::Context, age: f64) -> f32 {
    let fade = crate::ui::theme::motion_time(ctx, FADE_IN_SECS);
    if fade > 0.0 {
        (age as f32 / fade).clamp(0.0, 1.0)
    } else {
        1.0
    }
}

pub(crate) fn severity_color(
    colors: &crate::ui::theme::Palette,
    severity: Severity,
) -> egui::Color32 {
    match severity {
        Severity::Error => colors.error,
        Severity::Warning => colors.warning,
        _ => colors.success,
    }
}

/// The buttons a notice offers. An error with nothing better to do about it
/// leads to the log.
fn action_buttons(ui: &mut egui::Ui, notice: &Notice, action: &mut ToastAction) {
    let mut offer = |ui: &mut egui::Ui, label: &str, tip: Option<&str>, command: &Command| {
        let mut button = ui.button(label);
        if let Some(tip) = tip {
            button = button.on_hover_text(tip);
        }
        action.held |= button.has_focus();
        if button.clicked() {
            action.command = Some(command.clone());
        }
    };
    if notice.actions.is_empty() && notice.severity != Severity::Error {
        return;
    }
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        for choice in &notice.actions {
            offer(ui, choice.label, None, &choice.command);
        }
        if notice.actions.is_empty() {
            let tip = "Open the Output panel, which logs this message";
            offer(ui, "Show Output", Some(tip), &Command::ShowOutput);
        }
    });
}

/// The message column: title, detail and actions.
fn message_column(ui: &mut egui::Ui, notice: &Notice, width: f32, action: &mut ToastAction) {
    let colors = crate::ui::theme::palette(ui.visuals());
    ui.set_width(width);
    let text = if notice.count > 1 {
        format!("{} (×{})", notice.text, notice.count)
    } else {
        notice.text.clone()
    };
    let mut title = RichText::new(text).size(12.5).color(colors.text);
    if notice.detail.is_some() || !notice.actions.is_empty() {
        title = title.font(crate::ui::theme::semibold(ui.ctx(), 12.5));
    }
    ui.add(egui::Label::new(title).wrap());
    if let Some(detail) = &notice.detail {
        ui.add(egui::Label::new(RichText::new(detail).size(12.5).color(colors.muted)).wrap());
    }
    action_buttons(ui, notice, action);
}

fn dismiss_button(ui: &mut egui::Ui) -> egui::Response {
    let close = widgets::tool_button(ui, false, 0.0, |ui| {
        ui.add(
            egui::Button::new(icon::X)
                .frame(false)
                .min_size(egui::vec2(22.0, 22.0)),
        )
    })
    .on_hover_text("Dismiss");
    widgets::named(close, true, "Dismiss notification")
}

/// One toast card.
fn toast(ctx: &egui::Context, ui: &mut egui::Ui, notice: &Notice, now: f64) -> ToastAction {
    let colors = crate::ui::theme::palette(&ctx.style().visuals);
    let opacity = fade_in(ctx, now - notice.posted_at);
    if opacity < 1.0 {
        ctx.request_repaint();
    }
    ui.set_opacity(opacity);
    let mut action = ToastAction::default();
    let card = widgets::floating_frame(ctx)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(TEXT_WIDTH + 38.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if let Some(glyph) = glyph(notice.severity) {
                    let color = severity_color(&colors, notice.severity);
                    ui.label(RichText::new(glyph).size(14.0).color(color));
                }
                ui.vertical(|ui| message_column(ui, notice, TEXT_WIDTH, &mut action));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                    let close = dismiss_button(ui);
                    action.held |= close.has_focus();
                    action.dismissed = close.clicked();
                });
            });
        });
    action.held |= ui.rect_contains_pointer(card.response.rect);
    action
}

impl Workbench<'_> {
    /// Toasts at the top right, the newest first.
    pub(crate) fn notice_toasts(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|input| input.time);
        let toasts: Vec<Notice> = self
            .view
            .notices
            .toasts(now)
            .into_iter()
            .rev()
            .cloned()
            .collect();
        if toasts.is_empty() {
            return;
        }
        let mut chosen = None;
        egui::Area::new(egui::Id::new("notice_toasts"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-14.0, TOP_OFFSET))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                for notice in &toasts {
                    // Each keeps its ids while others come and go around it.
                    let action = ui
                        .push_id(notice.id, |ui| toast(ctx, ui, notice, now))
                        .inner;
                    if action.dismissed {
                        self.view.notices.dismiss(notice.id);
                    } else if let Some(command) = action.command {
                        self.view.notices.act(notice.id);
                        chosen = Some(command);
                    } else if action.held {
                        self.view.notices.hold(notice.id, now);
                    }
                }
            });
        if let Some(command) = chosen {
            self.command(command);
        }
    }

    /// The list under the bell: what popped up, newest first.
    pub(super) fn notifications_list(&mut self, bell: &egui::Response) {
        if std::mem::take(&mut self.view.notifications_requested) {
            egui::Popup::open_id(&bell.ctx, egui::Popup::default_response_id(bell));
        }
        let mut chosen = None;
        egui::Popup::menu(bell)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(LIST_WIDTH);
                self.view.notices.mark_read();
                let notices: Vec<Notice> = self.view.notices.list().cloned().collect();
                if notices.is_empty() {
                    nothing_new(ui);
                    return;
                }
                ui.horizontal(|ui| {
                    widgets::menu_heading(ui, "Notifications");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(egui::Button::new("Clear").frame(false)).clicked() {
                            chosen = Some(Command::ClearNotifications);
                        }
                    });
                });
                ScrollArea::vertical()
                    .max_height(LIST_HEIGHT)
                    .show(ui, |ui| {
                        for notice in &notices {
                            if let Some(command) = list_entry(ui, notice) {
                                self.view.notices.act(notice.id);
                                chosen = Some(command);
                            }
                        }
                    });
                if chosen.is_some() {
                    ui.close();
                }
            });
        if let Some(command) = chosen {
            self.command(command);
        }
    }
}

fn nothing_new(ui: &mut egui::Ui) {
    let colors = crate::ui::theme::palette(ui.visuals());
    ui.vertical_centered(|ui| {
        ui.add_space(12.0);
        ui.label(RichText::new(icon::BELL).size(18.0).color(colors.muted));
        ui.label(RichText::new("You’re all caught up").color(colors.text));
        ui.add(
            egui::Label::new(
                RichText::new("Results you may have missed collect here.")
                    .size(crate::ui::theme::META_SIZE)
                    .color(colors.muted),
            )
            .wrap(),
        );
        ui.add_space(12.0);
    });
}

fn list_entry(ui: &mut egui::Ui, notice: &Notice) -> Option<Command> {
    const TIME_WIDTH: f32 = 40.0;
    let colors = crate::ui::theme::palette(ui.visuals());
    let mut action = ToastAction::default();
    ui.push_id(notice.id, |ui| {
        ui.add_space(5.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let glyph = glyph(notice.severity).unwrap_or(icon::BELL);
            let color = severity_color(&colors, notice.severity);
            ui.label(RichText::new(glyph).size(14.0).color(color));
            let width = (ui.available_width() - TIME_WIDTH - 8.0).max(0.0);
            ui.vertical(|ui| message_column(ui, notice, width, &mut action));
            ui.label(
                RichText::new(&notice.clock)
                    .size(crate::ui::theme::META_SIZE)
                    .color(colors.muted),
            );
        });
        ui.add_space(5.0);
    });
    action.command
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::LumenApp;
    use crate::ui::theme::configure_ui;

    fn frame(app: &mut LumenApp, ctx: &egui::Context, time: f64) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.render_component(ctx, |workbench| workbench.notice_toasts(ctx)),
        )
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

    #[test]
    fn an_error_toast_stays_and_information_never_pops_up() {
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        let mut app = LumenApp::default();
        app.view
            .notices
            .post(Severity::Info, "Explorer refreshed", 0.0);
        assert!(texts(&frame(&mut app, &ctx, 0.5)).is_empty());
        app.view
            .notices
            .post(Severity::Error, "Could not pull: offline", 1.0);
        // An area measures itself on its first frame and draws on the next.
        frame(&mut app, &ctx, 1.05);
        let shown = texts(&frame(&mut app, &ctx, 1.1));
        assert!(
            shown.iter().any(|text| text.contains("Could not pull")),
            "{shown:?}"
        );
        assert!(shown.iter().any(|text| text == "Show Output"));
        let later = texts(&frame(&mut app, &ctx, 120.0));
        assert!(later.iter().any(|text| text.contains("Could not pull")));
    }

    #[test]
    fn dismissing_removes_the_toast_and_never_touches_the_document() {
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        let mut app = LumenApp::default();
        app.editor.new_file();
        app.editor.files[0].text = "unsaved".into();
        app.editor.files[0].dirty = true;
        app.view
            .notices
            .post(Severity::Error, "Failed to save", 0.0);
        let id = app.view.notices.toasts(0.0)[0].id;
        app.view.notices.dismiss(id);
        assert!(texts(&frame(&mut app, &ctx, 1.0)).is_empty());
        assert_eq!(app.editor.files[0].text, "unsaved");
        assert!(app.editor.files[0].dirty);
    }

    fn click(app: &mut LumenApp, ctx: &egui::Context, at: egui::Pos2, time: f64) {
        for pressed in [true, false] {
            let input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 600.0),
                )),
                events: vec![
                    egui::Event::PointerMoved(at),
                    egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                app.render_component(ctx, |workbench| workbench.notice_toasts(ctx));
            });
        }
    }

    fn center_of(output: &egui::FullOutput, needle: &str) -> Option<egui::Pos2> {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == needle => {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        })
    }

    #[test]
    fn a_toast_runs_its_action_once_and_waits_while_it_is_pointed_at() {
        use crate::app::notices::NoticeDraft;
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        let mut app = LumenApp::default();
        app.announce(
            NoticeDraft::new(Severity::Success, "Committed 1 file")
                .detail("Fix the parser")
                .action("Show", Command::ShowProblems),
        );
        app.observe_notices(&ctx);
        frame(&mut app, &ctx, 0.0);
        let shown = frame(&mut app, &ctx, 0.5);
        assert!(texts(&shown).iter().any(|text| text == "Fix the parser"));
        assert!(!texts(&shown).iter().any(|text| text == "Show Output"));
        let title = center_of(&shown, "Committed 1 file").expect("title");
        let action = center_of(&shown, "Show").expect("action");
        assert!(title.x > 500.0 && title.y < 200.0, "top right: {title:?}");
        // Pointed at just before it would leave, it stays a little longer.
        click(&mut app, &ctx, title, 9.8);
        assert!(!texts(&frame(&mut app, &ctx, 12.0)).is_empty());
        click(&mut app, &ctx, action, 12.1);
        assert!(app.view.problems.open);
        assert!(texts(&frame(&mut app, &ctx, 12.2)).is_empty());
    }

    #[test]
    fn the_bell_lists_what_popped_up_and_opening_it_marks_everything_read() {
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        let mut app = LumenApp::default();
        app.view
            .notices
            .post(Severity::Error, "Could not pull: offline", 0.0);
        app.view.notices.post(Severity::Info, "Refreshed", 0.0);
        let bar = |app: &mut LumenApp| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 600.0),
                )),
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                app.render_component(ctx, |workbench| workbench.title_bar(ctx));
            })
        };
        bar(&mut app);
        assert_eq!(app.view.notices.unread(), 1);
        app.execute(Command::ShowNotifications, &ctx);
        bar(&mut app);
        bar(&mut app);
        let shown = texts(&bar(&mut app));
        assert_eq!(app.view.notices.unread(), 0);
        assert!(shown.iter().any(|text| text.contains("Could not pull")));
        assert!(!shown.iter().any(|text| text.contains("Refreshed")));
        app.execute(Command::ClearNotifications, &ctx);
        bar(&mut app);
        let shown = texts(&bar(&mut app));
        assert!(shown.iter().any(|text| text.contains("all caught up")));
    }
}
