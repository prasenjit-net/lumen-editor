use crate::{app::command::Command, icon};
use eframe::egui::{self, Color32, CornerRadius, FontId, Frame, Margin, RichText, Stroke, Vec2};
use std::path::Path;

/// Give an icon-only control a spoken name. Tooltips are not read by screen
/// readers, and a bare glyph would be announced as a private-use character.
pub(crate) fn named(response: egui::Response, enabled: bool, name: &str) -> egui::Response {
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, name));
    response
}

/// Paint the state of an icon-only control behind the button `add` creates:
/// hover, pressed, on (toggles) and keyboard focus. The button itself is built
/// by the caller, so its widget ID, rect, enabled state and text are unchanged;
/// the fill goes into a slot reserved before it, so the glyph stays on top.
/// `inset` shrinks the painted area inside the button rect.
pub(crate) fn tool_button(
    ui: &mut egui::Ui,
    on: bool,
    inset: f32,
    add: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    let colors = crate::ui::theme::palette(ui.visuals());
    let slot = ui.painter().add(egui::Shape::Noop);
    let response = add(ui);
    let rect = response.rect.shrink(inset);
    let radius = CornerRadius::same(crate::ui::theme::CONTROL_RADIUS);
    let mut shapes = Vec::new();
    // Fills fade in and out (a moment, not a flourish). Reduced motion makes the
    // animation time zero, so they jump to their target; a control's first frame
    // never fades.
    let ctx = ui.ctx().clone();
    let on_amount = ctx.animate_bool_with_time(
        response.id.with("tool_on"),
        on,
        crate::ui::theme::motion_time(&ctx, 0.15),
    );
    if on_amount > 0.0 {
        shapes.push(egui::Shape::rect_filled(
            rect,
            radius,
            colors.control_on.linear_multiply(on_amount),
        ));
        shapes.push(egui::Shape::rect_stroke(
            rect,
            radius,
            Stroke::new(1.0_f32, colors.control_on_edge.linear_multiply(on_amount)),
            egui::StrokeKind::Inside,
        ));
    }
    let hover_amount = ctx.animate_bool_with_time(
        response.id.with("tool_hover"),
        response.enabled() && response.hovered(),
        crate::ui::theme::motion_time(&ctx, 0.12),
    );
    if response.enabled() {
        if response.is_pointer_button_down_on() {
            shapes.push(egui::Shape::rect_filled(
                rect,
                radius,
                colors.control_pressed,
            ));
        } else if hover_amount > 0.0 {
            shapes.push(egui::Shape::rect_filled(
                rect,
                radius,
                colors.control_hover.linear_multiply(hover_amount),
            ));
        }
        // Focus is drawn for the keyboard only; a pointer press never shows it.
        if response.has_focus() && !response.is_pointer_button_down_on() && !response.clicked() {
            shapes.push(egui::Shape::rect_stroke(
                rect,
                radius,
                Stroke::new(1.0_f32, colors.lamp_line),
                egui::StrokeKind::Inside,
            ));
        }
    }
    ui.painter().set(slot, egui::Shape::Vec(shapes));
    response
}

/// Paint a list row behind its content: the hover fill, or the lamp wash and
/// mark of the selected row, and a ring for keyboard focus. Every list and tree
/// uses this, so "where you are" looks the same everywhere.
pub(crate) fn paint_row(
    ui: &egui::Ui,
    rect: egui::Rect,
    selected: bool,
    hovered: bool,
    focused: bool,
) {
    use crate::ui::theme::ROW_RADIUS;
    let colors = crate::ui::theme::palette(ui.visuals());
    if selected || hovered {
        let fill = if selected {
            colors.active
        } else {
            colors.hover
        };
        ui.painter().rect_filled(rect, ROW_RADIUS, fill);
    }
    if selected {
        let mark = egui::Rect::from_min_max(
            egui::pos2(rect.left(), rect.top() + rect.height() * 0.26),
            egui::pos2(rect.left() + 3.0, rect.bottom() - rect.height() * 0.26),
        );
        ui.painter().rect_filled(mark, 2, colors.lamp_line);
    }
    if focused {
        // Keyboard focus is independent of selection and survives hover.
        ui.painter().rect_stroke(
            rect.shrink(0.5),
            ROW_RADIUS,
            Stroke::new(1.0_f32, colors.lamp_line),
            egui::StrokeKind::Inside,
        );
    }
}

/// `Ui::selectable_label` in the colors of a selected row. egui fills it with
/// the color of selected text, which here means something else.
pub(crate) fn selectable(
    ui: &mut egui::Ui,
    selected: bool,
    label: impl Into<egui::WidgetText>,
) -> egui::Response {
    with_row_selection(ui, |ui| ui.selectable_label(selected, label.into()))
}

/// `Ui::selectable_value` in the colors of a selected row.
pub(crate) fn selectable_value<T: PartialEq>(
    ui: &mut egui::Ui,
    current: &mut T,
    value: T,
    label: impl Into<egui::WidgetText>,
) -> egui::Response {
    with_row_selection(ui, |ui| ui.selectable_value(current, value, label.into()))
}

/// Run `add` with selected widgets drawn like selected rows.
pub(crate) fn with_row_selection<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let text_selection = ui.visuals().selection.bg_fill;
    ui.visuals_mut().selection.bg_fill = crate::ui::theme::palette(ui.visuals()).active;
    let result = add(ui);
    ui.visuals_mut().selection.bg_fill = text_selection;
    result
}

/// The dot that means "waiting for you".
pub(crate) fn lamp_dot(ui: &egui::Ui, center: egui::Pos2) {
    let colors = crate::ui::theme::palette(ui.visuals());
    ui.painter()
        .circle_filled(center, 6.5, colors.lamp.gamma_multiply(0.18));
    ui.painter().circle_filled(center, 4.0, colors.lamp);
}

/// Offers to describe a failure to the agent. The message is only written, so
/// this is a quiet button and not the primary action.
pub(crate) fn ask_to_fix_button(ui: &mut egui::Ui) -> bool {
    let colors = crate::ui::theme::palette(ui.visuals());
    let text = format!("{}  Ask to fix", icon::AGENT);
    ui.add(egui::Button::new(
        RichText::new(text).size(12.0).color(colors.text),
    ))
    .on_hover_text("Describe this failure in the agent's message box. You send it.")
    .clicked()
}

/// Text for a badge count: "99+" past two digits.
pub(crate) fn badge_text(count: usize) -> String {
    if count > 99 {
        "99+".into()
    } else {
        count.to_string()
    }
}

/// A small filled count badge centred on `center`. Draws nothing for zero.
pub(crate) fn count_badge(
    ui: &egui::Ui,
    center: egui::Pos2,
    count: usize,
    fill: Color32,
    ink: Color32,
) {
    if count == 0 {
        return;
    }
    let galley = ui
        .painter()
        .layout_no_wrap(badge_text(count), FontId::proportional(9.5), ink);
    let size = Vec2::new((galley.size().x + 8.0).max(16.0), 16.0);
    let rect = egui::Rect::from_center_size(center, size);
    ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
    ui.painter().galley(
        egui::pos2(
            rect.center().x - galley.size().x / 2.0,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        ink,
    );
}

/// A clickable item on the status bar: a translucent fill on hover and
/// while pressed, and a pointing hand. Built like `tool_button`, behind the item.
pub(crate) fn status_item(
    ui: &mut egui::Ui,
    add: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    let colors = crate::ui::theme::palette(ui.visuals());
    let slot = ui.painter().add(egui::Shape::Noop);
    let response = add(ui).on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if response.is_pointer_button_down_on() {
        Some(colors.control_pressed)
    } else if response.hovered() {
        Some(colors.control_hover)
    } else {
        None
    };
    if let Some(fill) = fill {
        ui.painter().set(
            slot,
            egui::Shape::rect_filled(
                response.rect.expand2(Vec2::new(4.0, 2.0)),
                CornerRadius::same(crate::ui::theme::ROW_RADIUS),
                fill,
            ),
        );
    }
    response
}

/// A spinner just left of a button's centred `label`, for a control that is
/// working. egui's spinner asks for repaints, so it keeps turning.
pub(crate) fn spinner_before_label(
    ui: &egui::Ui,
    response: &egui::Response,
    label: &str,
    color: Color32,
) {
    const SIZE: f32 = 12.0;
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text_width =
        ui.fonts_mut(|fonts| fonts.layout_no_wrap(label.to_owned(), font, color).size().x);
    let center = egui::pos2(
        response.rect.center().x - text_width / 2.0 - SIZE,
        response.rect.center().y,
    );
    egui::Spinner::new()
        .size(SIZE)
        .color(color)
        .paint_at(ui, egui::Rect::from_center_size(center, Vec2::splat(SIZE)));
}

/// Give fields and checkboxes the editor's color as a well. A floating surface has
/// the color fields normally have, so without this they cannot be seen on one.
pub(crate) fn sunken_fields(ui: &mut egui::Ui) {
    let colors = crate::ui::theme::palette(ui.visuals());
    let visuals = ui.visuals_mut();
    visuals.text_edit_bg_color = Some(colors.bg);
    visuals.widgets.inactive.bg_fill = colors.bg;
    visuals.widgets.hovered.bg_fill = colors.bg;
}

/// The arrow of a drop-down list, from Lumen's own icons.
pub(crate) fn combo_arrow(
    ui: &egui::Ui,
    rect: egui::Rect,
    visuals: &egui::style::WidgetVisuals,
    _open: bool,
) {
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        icon::CARET_DOWN,
        egui::FontId::proportional(12.0),
        visuals.fg_stroke.color,
    );
}

/// A checkbox whose box has a visible border, so an unchecked box doesn't
/// disappear into the surface behind it.
pub(crate) fn checkbox(
    ui: &mut egui::Ui,
    value: &mut bool,
    label: impl Into<egui::WidgetText>,
) -> egui::Response {
    let colors = crate::ui::theme::palette(ui.visuals());
    ui.scope(|ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        for state in [
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
        ] {
            state.bg_stroke = Stroke::new(1.0_f32, colors.checkbox_border);
            state.corner_radius = CornerRadius::same(4);
        }
        ui.checkbox(value, label)
    })
    .inner
}

/// An on/off switch with its label. Yellow is for "where you are", so on is blue.
pub(crate) fn switch(ui: &mut egui::Ui, value: &mut bool, label: &str) -> egui::Response {
    const TRACK: Vec2 = Vec2::new(30.0, 17.0);
    const GAP: f32 = 9.0;
    let colors = crate::ui::theme::palette(ui.visuals());
    let font = egui::FontId::proportional(13.0);
    let room = (ui.available_width() - TRACK.x - GAP).max(20.0);
    let text = fit_galley(ui, label, font, colors.text, room);
    let size = Vec2::new(TRACK.x + GAP + text.size().x, 24.0);
    let (rect, mut response) = ui.allocate_exact_size(size, egui::Sense::click());
    if response.clicked() {
        *value = !*value;
        response.mark_changed();
    }
    let on = *value;
    let time = crate::ui::theme::motion_time(ui.ctx(), 0.12);
    let amount = ui
        .ctx()
        .animate_bool_with_time(response.id.with("switch"), on, time);
    let track = egui::Rect::from_min_size(
        egui::pos2(rect.left(), rect.center().y - TRACK.y / 2.0),
        TRACK,
    );
    let edge = if response.has_focus() {
        colors.lamp_line
    } else if on {
        colors.accent
    } else {
        colors.checkbox_border
    };
    let knob = if on { colors.on_accent } else { colors.muted };
    let painter = ui.painter();
    painter.rect(
        track,
        9,
        colors.input.lerp_to_gamma(colors.accent, amount),
        Stroke::new(1.0_f32, edge),
        egui::StrokeKind::Inside,
    );
    let from = track.left() + TRACK.y / 2.0;
    let to = track.right() - TRACK.y / 2.0;
    let center = egui::pos2(egui::lerp(from..=to, amount), track.center().y);
    painter.circle_filled(center, 5.5, knob);
    painter.galley(
        egui::pos2(track.right() + GAP, rect.center().y - text.size().y / 2.0),
        text,
        colors.text,
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), on, label)
    });
    response
}

/// A few short, mutually exclusive choices side by side. Returns the one picked.
pub(crate) fn segmented<'a>(
    ui: &mut egui::Ui,
    choices: &[&'a str],
    current: &str,
) -> Option<&'a str> {
    let colors = crate::ui::theme::palette(ui.visuals());
    let mut picked = None;
    Frame::new()
        .fill(colors.input)
        .stroke(Stroke::new(1.0_f32, colors.border))
        .corner_radius(crate::ui::theme::CONTROL_RADIUS)
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for choice in choices {
                    let selected = *choice == current;
                    let (fill, ink) = if selected {
                        (colors.over, colors.text)
                    } else {
                        (Color32::TRANSPARENT, colors.muted)
                    };
                    let response = tool_button(ui, false, 0.0, |ui| {
                        ui.add(
                            egui::Button::new(RichText::new(*choice).color(ink))
                                .fill(fill)
                                .stroke(Stroke::NONE)
                                .corner_radius(crate::ui::theme::ROW_RADIUS)
                                .min_size(Vec2::new(40.0, 22.0)),
                        )
                    });
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::RadioButton,
                            ui.is_enabled(),
                            selected,
                            *choice,
                        )
                    });
                    if response.clicked() && !selected {
                        picked = Some(*choice);
                    }
                }
            });
        });
    picked
}

pub(crate) struct HeaderAction {
    pub(crate) glyph: &'static str,
    pub(crate) tooltip: &'static str,
    pub(crate) command: Command,
    pub(crate) enabled: bool,
}

/// Compact workbench header: title stays left; actions stay at the right edge.
/// Reserve action space first so a long title never pushes buttons out of view.
pub(crate) fn panel_header(
    ui: &mut egui::Ui,
    title: &str,
    actions: &[HeaderAction],
) -> Option<Command> {
    panel_header_with_menu(ui, title, actions, None)
}

/// `panel_header` with a trailing `⋯` menu at the fixed right edge, after the
/// icon actions. The menu is for commands that do not deserve a header icon.
pub(crate) fn panel_header_with_menu(
    ui: &mut egui::Ui,
    title: &str,
    actions: &[HeaderAction],
    menu: Option<(&str, &[MenuEntry])>,
) -> Option<Command> {
    let colors = crate::ui::theme::palette(ui.visuals());
    header_row(ui, actions, menu, |ui| {
        ui.add(
            egui::Label::new(
                RichText::new(title)
                    .font(crate::ui::theme::semibold(ui.ctx(), 13.0))
                    .color(colors.text),
            )
            .halign(egui::Align::LEFT)
            .truncate(),
        );
        None
    })
}

/// A selectable tab in a bottom-panel header (Terminal / Output).
pub(crate) struct PanelTab<'a> {
    pub(crate) label: &'a str,
    pub(crate) active: bool,
    pub(crate) command: Command,
    /// Hover text; empty for none.
    pub(crate) tooltip: &'a str,
    /// A fixed-width status slot, kept while there is nothing to mark.
    pub(crate) indicator: Option<TabMark>,
}

/// What an agent's tab says about its chats.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum TabMark {
    Nothing,
    /// Waiting for you.
    Lamp,
    /// Working.
    Spinner,
    Glyph(&'static str, Color32),
}

/// Text size of the tabs in a panel header.
const TAB_TEXT: f32 = 12.5;

/// The short lamp-colored mark under the active tab, centred on `x`.
pub(crate) fn lamp_underline(ui: &egui::Ui, x: f32, y: f32) {
    let mark = egui::Rect::from_center_size(egui::pos2(x, y), Vec2::new(22.0, 2.0));
    let color = crate::ui::theme::palette(ui.visuals()).lamp_line;
    ui.painter().rect_filled(mark, 1, color);
}

/// Room after an agent's name for its status glyph.
const STATUS_WIDTH: f32 = 16.0;

/// Longest a tab label may be before it is truncated with an ellipsis.
const MAX_TAB_WIDTH: f32 = 170.0;

/// Same geometry as `panel_header`, with tabs where the title would be. The
/// active tab carries the lamp mark; actions stay at the right.
pub(crate) fn tabbed_panel_header(
    ui: &mut egui::Ui,
    tabs: &[PanelTab],
    actions: &[HeaderAction],
) -> Option<Command> {
    tabbed_panel_header_with_menu(ui, tabs, actions, None)
}

/// `tabbed_panel_header` with a trailing `⋯` menu after the icon actions, for
/// commands that move out of the header when it is too narrow to show them all.
pub(crate) fn tabbed_panel_header_with_menu(
    ui: &mut egui::Ui,
    tabs: &[PanelTab],
    actions: &[HeaderAction],
    menu: Option<(&str, &[MenuEntry])>,
) -> Option<Command> {
    let colors = crate::ui::theme::palette(ui.visuals());
    header_row(ui, actions, menu, |ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let mut clicked = None;
        // Many tabs (task runs) must stay reachable: the strip scrolls sideways
        // inside the space left of the actions, and the active tab is kept in view.
        let seen_id = ui.id().with("tab_strip_active");
        let active_label = tabs
            .iter()
            .find(|tab| tab.active)
            .map(|tab| tab.label.to_string());
        let previous: Option<Option<String>> = ui.data(|data| data.get_temp(seen_id));
        let reveal = previous.as_ref() != Some(&active_label);
        ui.data_mut(|data| data.insert_temp(seen_id, active_label));
        egui::ScrollArea::horizontal()
            .id_salt("bottom_tab_strip")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                for tab in tabs {
                    let response = ui
                        .scope(|ui| {
                            ui.set_max_width(MAX_TAB_WIDTH);
                            if let Some(mark) = tab.indicator {
                                return indicated_tab(ui, tab, mark);
                            }
                            ui.add(
                                egui::Label::new(
                                    RichText::new(tab.label)
                                        .font(crate::ui::theme::medium(ui.ctx(), TAB_TEXT))
                                        .color(if tab.active {
                                            colors.text
                                        } else {
                                            colors.muted
                                        }),
                                )
                                // A selectable label would start a text selection on click, and
                                // that selection would then sweep over whatever panel replaces it.
                                .selectable(false)
                                .sense(egui::Sense::click())
                                .truncate(),
                            )
                        })
                        .inner;
                    let response = if tab.tooltip.is_empty() {
                        response
                    } else {
                        response.on_hover_text(tab.tooltip)
                    };
                    if tab.active {
                        let rect = response.rect;
                        // The status slot after an agent's name is not part of the label.
                        let slot = if tab.indicator.is_some() {
                            STATUS_WIDTH
                        } else {
                            0.0
                        };
                        lamp_underline(ui, rect.center().x - slot / 2.0, rect.bottom() + 5.0);
                        if reveal {
                            response.scroll_to_me(None);
                        }
                    }
                    if response
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                        && !tab.active
                    {
                        clicked = Some(tab.command.clone());
                    }
                }
            });
        clicked
    })
}

/// Agent status changes must not resize tabs or change their widget identity.
fn indicated_tab(ui: &mut egui::Ui, tab: &PanelTab<'_>, mark: TabMark) -> egui::Response {
    let colors = crate::ui::theme::palette(ui.visuals());
    let font = crate::ui::theme::medium(ui.ctx(), TAB_TEXT);
    let foreground = if tab.active {
        colors.text
    } else {
        colors.muted
    };
    let mut job =
        egui::text::LayoutJob::simple_singleline(tab.label.into(), font.clone(), foreground);
    job.wrap.max_width = MAX_TAB_WIDTH - STATUS_WIDTH;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(galley.size().x + STATUS_WIDTH, galley.size().y.max(16.0)),
        egui::Sense::click(),
    );
    ui.painter().galley(
        egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0),
        galley,
        foreground,
    );
    let center = egui::pos2(rect.right() - STATUS_WIDTH / 2.0, rect.center().y);
    match mark {
        TabMark::Nothing => {}
        TabMark::Lamp => lamp_dot(ui, center),
        TabMark::Spinner => egui::Spinner::new()
            .color(colors.info)
            .paint_at(ui, egui::Rect::from_center_size(center, Vec2::splat(11.0))),
        TabMark::Glyph(glyph, color) => {
            ui.painter()
                .text(center, egui::Align2::CENTER_CENTER, glyph, font, color);
        }
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            crate::ui::theme::ROW_RADIUS,
            Stroke::new(1.0_f32, colors.lamp_line),
            egui::StrokeKind::Inside,
        );
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            tab.active,
            format!("{}: {}", tab.label, tab.tooltip),
        )
    });
    response
}

fn header_row(
    ui: &mut egui::Ui,
    actions: &[HeaderAction],
    menu: Option<(&str, &[MenuEntry])>,
    draw_title: impl FnOnce(&mut egui::Ui) -> Option<Command>,
) -> Option<Command> {
    const HEIGHT: f32 = 38.0;
    const LEFT_INSET: f32 = 13.0;
    const RIGHT_INSET: f32 = 8.0;
    const BUTTON_SIZE: f32 = 22.0;
    const GAP: f32 = 4.0;

    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), HEIGHT),
        egui::Sense::hover(),
    );
    let slots = actions.len() + usize::from(menu.is_some());
    let actions_width = slots as f32 * BUTTON_SIZE + slots.saturating_sub(1) as f32 * GAP;
    let actions_left = rect.right() - RIGHT_INSET - actions_width;
    let title_left = rect.left() + LEFT_INSET;
    let title_right = if slots == 0 {
        rect.right() - RIGHT_INSET
    } else {
        actions_left - GAP
    };
    let title_rect = egui::Rect::from_min_max(
        egui::pos2(title_left, rect.top()),
        egui::pos2(title_right.max(title_left), rect.bottom()),
    );
    // Use a child UI for positioned controls: `put` advances its own cursor,
    // which must not change the parent row's already-allocated height.
    let mut header_ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("panel_header")
            .max_rect(rect),
    );
    let title_command = header_ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(title_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.set_clip_rect(title_rect.intersect(ui.clip_rect()));
            draw_title(ui)
        },
    );
    let mut clicked = title_command.inner;
    for (index, action) in actions.iter().enumerate() {
        let button_rect = egui::Rect::from_min_size(
            egui::pos2(
                actions_left + index as f32 * (BUTTON_SIZE + GAP),
                rect.center().y - BUTTON_SIZE / 2.0,
            ),
            Vec2::splat(BUTTON_SIZE),
        );
        let button = tool_button(&mut header_ui, false, 0.0, |ui| {
            ui.add_enabled_ui(action.enabled, |ui| {
                ui.put(button_rect, egui::Button::new(action.glyph).frame(false))
            })
            .inner
        });
        // egui shows a disabled widget's tooltip only through the disabled variant.
        let button = if action.enabled {
            button.on_hover_text(action.tooltip)
        } else {
            button.on_disabled_hover_text(action.tooltip)
        };
        if named(button, action.enabled, action.tooltip).clicked() {
            clicked = Some(action.command.clone());
        }
    }
    if let Some((name, entries)) = menu {
        let menu_rect = egui::Rect::from_min_size(
            egui::pos2(
                actions_left + actions.len() as f32 * (BUTTON_SIZE + GAP),
                rect.center().y - BUTTON_SIZE / 2.0,
            ),
            Vec2::splat(BUTTON_SIZE),
        );
        if let Some(command) = overflow_menu(&mut header_ui, menu_rect, name, entries) {
            clicked = Some(command);
        }
    }
    clicked
}

/// One entry of a `⋯` menu. Entries only name a `Command`; the menu never runs
/// logic, so palette, shortcuts and menus keep sharing command behavior.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MenuEntry {
    /// Non-interactive line naming what the menu acts on.
    Caption(String),
    Separator,
    Item(MenuItem),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MenuItem {
    pub(crate) label: String,
    pub(crate) shortcut: Option<&'static str>,
    pub(crate) command: Command,
    /// Why the item cannot be used right now; `None` when it can.
    pub(crate) disabled: Option<String>,
    /// Destructive or history-rewriting; drawn in the error color.
    pub(crate) danger: bool,
}

impl MenuItem {
    pub(crate) fn new(label: impl Into<String>, command: Command) -> Self {
        Self {
            label: label.into(),
            shortcut: None,
            command,
            disabled: None,
            danger: false,
        }
    }

    /// Disabled with a reason shown on hover when `reason` is `Some`.
    pub(crate) fn unless(mut self, reason: Option<impl Into<String>>) -> Self {
        self.disabled = reason.map(Into::into);
        self
    }

    pub(crate) fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub(crate) fn entry(self) -> MenuEntry {
        MenuEntry::Item(self)
    }
}

/// A frameless `⋯` button at `rect` that opens `entries`. Returns the chosen
/// command; the menu closes on click and disabled items explain themselves.
pub(crate) fn overflow_menu(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    name: &str,
    entries: &[MenuEntry],
) -> Option<Command> {
    let colors = crate::ui::theme::palette(ui.visuals());
    let mut chosen = None;
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::centered_and_justified(
                egui::Direction::LeftToRight,
            )),
        |ui| {
            let button = egui::Button::new(RichText::new(icon::ELLIPSIS).color(colors.muted))
                .frame(false)
                .min_size(rect.size());
            let (response, _) =
                egui::containers::menu::MenuButton::from_button(button).ui(ui, |ui| {
                    ui.set_min_width(220.0);
                    chosen = menu_entries(ui, entries);
                });
            named(response.on_hover_text(name), true, name);
        },
    );
    chosen
}

/// Draws `entries` inside an open menu or context menu and returns the chosen
/// command, closing the menu when one is chosen.
pub(crate) fn menu_entries(ui: &mut egui::Ui, entries: &[MenuEntry]) -> Option<Command> {
    let colors = crate::ui::theme::palette(ui.visuals());
    let mut chosen = None;
    for entry in entries {
        match entry {
            MenuEntry::Caption(text) => {
                ui.label(
                    RichText::new(text)
                        .size(crate::ui::theme::META_SIZE)
                        .color(colors.muted),
                );
                ui.separator();
            }
            MenuEntry::Separator => {
                ui.separator();
            }
            MenuEntry::Item(item) => {
                let mut text = RichText::new(&item.label);
                if item.danger {
                    text = text.color(colors.error);
                }
                let mut button = egui::Button::new(text);
                if let Some(shortcut) = item.shortcut {
                    button = button.shortcut_text(shortcut);
                }
                let response = ui.add_enabled(item.disabled.is_none(), button);
                let response = match &item.disabled {
                    Some(reason) => response.on_disabled_hover_text(reason),
                    None => response,
                };
                if response.clicked() {
                    chosen = Some(item.command.clone());
                    ui.close();
                }
            }
        }
    }
    chosen
}

/// Names a group of entries in a menu.
pub(crate) fn menu_heading(ui: &mut egui::Ui, text: &str) {
    let color = crate::ui::theme::palette(ui.visuals()).muted;
    let font = crate::ui::theme::semibold(ui.ctx(), crate::ui::theme::META_SIZE);
    ui.add_space(3.0);
    ui.label(RichText::new(text).font(font).color(color));
    ui.add_space(3.0);
}

/// Gap above an empty state's content: generous in a tall pane, small enough in a
/// short split group that the title and its actions are not pushed out of view.
pub(crate) fn empty_state_top(ui: &egui::Ui) -> f32 {
    (ui.available_height() * 0.2).clamp(12.0, 130.0)
}

/// `text` cut with an ellipsis so it is no wider than `max_width` when drawn in
/// `font`; unchanged when it already fits. Measures glyphs, not characters.
pub(crate) fn ellipsize(ui: &egui::Ui, text: &str, font: &FontId, max_width: f32) -> String {
    let measure = |candidate: &str| {
        ui.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(candidate.to_owned(), font.clone(), Color32::WHITE)
                .size()
                .x
        })
    };
    if measure(text) <= max_width {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut low, mut high) = (0, chars.len());
    while low < high {
        let mid = (low + high).div_ceil(2);
        let candidate: String = chars[..mid].iter().collect::<String>() + "…";
        if measure(&candidate) <= max_width {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    chars[..low].iter().collect::<String>() + "…"
}

/// Lay `text` out on one line no wider than `max_width`, ending in an ellipsis
/// when it does not fit. Long branch, path and error text must never widen a pane.
pub(crate) fn fit_galley(
    ui: &egui::Ui,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping {
        max_width: max_width.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.painter().layout_job(job)
}

/// A small action drawn at the right of a `disclosure_row` while it is hovered.
pub(crate) struct RowAction {
    pub(crate) glyph: &'static str,
    pub(crate) tooltip: &'static str,
    pub(crate) enabled: bool,
}

pub(crate) struct DisclosureOutcome {
    /// The row itself was clicked: expand or collapse.
    pub(crate) toggled: bool,
    /// Index into the `actions` passed in.
    pub(crate) action: Option<usize>,
}

/// A collapsible group header: caret, title, count badge, and hover actions.
pub(crate) fn disclosure_row(
    ui: &mut egui::Ui,
    collapsed: bool,
    title: &str,
    count: usize,
    actions: &[RowAction],
) -> DisclosureOutcome {
    const BUTTON: f32 = 20.0;
    let colors = crate::ui::theme::palette(ui.visuals());
    let height = crate::ui::theme::row_height(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), height),
        egui::Sense::click(),
    );
    let hovered = ui.rect_contains_pointer(rect);
    paint_row(ui, rect, false, hovered, response.has_focus());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{title} {count}"))
    });
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.text(
        egui::pos2(rect.left() + 4.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        if collapsed {
            icon::CARET_RIGHT
        } else {
            icon::CARET_DOWN
        },
        FontId::proportional(12.0),
        colors.muted,
    );
    let heading = painter.layout_no_wrap(title.to_owned(), FontId::proportional(11.0), colors.text);
    let heading_pos = egui::pos2(rect.left() + 20.0, rect.center().y - heading.size().y / 2.0);
    let heading_right = heading_pos.x + heading.size().x;
    painter.galley(heading_pos, heading, colors.text);
    if count > 0 {
        let badge =
            painter.layout_no_wrap(count.to_string(), FontId::proportional(10.0), colors.muted);
        let badge_rect = egui::Rect::from_min_size(
            egui::pos2(heading_right + 6.0, rect.center().y - 7.5),
            Vec2::new(badge.size().x + 10.0, 15.0),
        );
        painter.rect_filled(badge_rect, CornerRadius::same(8), colors.input);
        painter.galley(
            egui::pos2(
                badge_rect.center().x - badge.size().x / 2.0,
                badge_rect.center().y - badge.size().y / 2.0,
            ),
            badge,
            colors.muted,
        );
    }
    let mut action = None;
    // Keep the actions while the row or one of them has keyboard focus so Tab
    // can reach them; remembered because they only exist once shown.
    let focus_key = response.id.with("actions_focus");
    let focus_within = ui
        .data(|data| data.get_temp::<bool>(focus_key))
        .unwrap_or(false);
    let mut focused = response.has_focus();
    if hovered || focus_within {
        for (index, spec) in actions.iter().rev().enumerate() {
            let button_rect = egui::Rect::from_min_size(
                egui::pos2(
                    rect.right() - 4.0 - (index as f32 + 1.0) * BUTTON,
                    rect.center().y - BUTTON / 2.0,
                ),
                Vec2::splat(BUTTON),
            );
            let button = tool_button(ui, false, 0.0, |ui| {
                ui.add_enabled_ui(spec.enabled, |ui| {
                    ui.put(button_rect, egui::Button::new(spec.glyph).frame(false))
                })
                .inner
            });
            // egui shows tooltips on disabled widgets only via the disabled variant.
            let button = if spec.enabled {
                button.on_hover_text(spec.tooltip)
            } else {
                button.on_disabled_hover_text(spec.tooltip)
            };
            focused |= button.has_focus();
            if named(button, spec.enabled, spec.tooltip).clicked() {
                action = Some(actions.len() - 1 - index);
            }
        }
    }
    ui.data_mut(|data| data.insert_temp(focus_key, focused));
    DisclosureOutcome {
        toggled: action.is_none() && response.clicked(),
        action,
    }
}

/// A workbench pane: rounded, with a hairline edge drawn over its content so
/// nothing inside can hide the corners. The edge warms up while the keyboard is
/// in the pane.
pub(crate) fn pane<R>(
    ui: &mut egui::Ui,
    fill: Color32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let colors = crate::ui::theme::palette(ui.visuals());
    let radius = crate::ui::theme::PANE_RADIUS;
    let output = Frame::default()
        .fill(fill)
        .corner_radius(radius)
        .show(ui, |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
            add(ui)
        });
    let rect = output.response.rect;
    // Content that fills the pane (the editor) would square off its corners.
    // A floating pane has other panes behind it and no such content.
    if ui.layer_id().order == egui::Order::Background {
        ui.painter()
            .with_clip_rect(rect.intersect(ui.clip_rect()))
            .rect_stroke(
                rect,
                radius,
                Stroke::new(f32::from(radius) / 2.0, colors.canvas),
                egui::StrokeKind::Outside,
            );
    }
    let focused = ui
        .memory(|memory| memory.focused())
        .and_then(|id| ui.ctx().read_response(id))
        .is_some_and(|focus| {
            focus.layer_id == ui.layer_id() && rect.contains(focus.interact_rect.center())
        });
    let edge = if focused {
        colors.border.lerp_to_gamma(colors.lamp_line, 0.48)
    } else {
        colors.border
    };
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0_f32, edge),
        egui::StrokeKind::Inside,
    );
    output
}
/// Frame shared by every surface that floats above the editor: quick inputs,
/// prompts and dialogs. The drop shadow comes from the theme's window shadow.
pub(crate) fn floating_frame(ctx: &egui::Context) -> Frame {
    let colors = crate::ui::theme::palette(&ctx.style().visuals);
    Frame::window(&ctx.style())
        .fill(colors.raise)
        .corner_radius(crate::ui::theme::PANE_RADIUS)
        .stroke(Stroke::new(1.0_f32, colors.float_border))
}
/// The window behind the panes. Neighbouring panes each add half the gutter.
pub(crate) fn canvas(ctx: &egui::Context) -> Frame {
    Frame::default()
        .fill(crate::ui::theme::palette(&ctx.style().visuals).canvas)
        .inner_margin(Margin::same(GUTTER / 2))
}
/// Space between panes, and between panes and the window's sides.
pub(crate) const GUTTER: i8 = 6;

pub(crate) fn explorer_row(
    ui: &mut egui::Ui,
    text: String,
    indent: usize,
    selected: bool,
) -> egui::Response {
    explorer_row_with_icon(ui, None, None, text, None, indent, selected)
}

/// Gap between a pane's edge and the rows of a tree.
const ROW_INSET: f32 = 6.0;
/// Width reserved at a row's right edge for its Git status letter.
const BADGE_COLUMN: f32 = 20.0;

/// Spoken form of a Git status letter drawn in an Explorer row.
pub(crate) fn git_badge_label(badge: char) -> &'static str {
    match badge {
        '!' => "Conflict",
        'U' => "Untracked",
        'A' => "Added",
        'D' => "Deleted",
        'S' => "Staged",
        _ => "Modified",
    }
}

/// An explorer row with an optional disclosure caret and a coloured file or
/// folder icon ahead of the label, and a Git status letter in its own column at
/// the right edge. The name is cut with an ellipsis before it can reach the
/// badge. `indent` is where the row's first element starts.
pub(crate) fn explorer_row_with_icon(
    ui: &mut egui::Ui,
    caret: Option<&str>,
    file_icon: Option<crate::ui::file_icons::FileIcon>,
    text: String,
    badge: Option<char>,
    indent: usize,
    selected: bool,
) -> egui::Response {
    let colors = crate::ui::theme::palette(ui.visuals());
    let height = crate::ui::theme::row_height(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), height),
        egui::Sense::click(),
    );
    paint_row(
        ui,
        rect.shrink2(Vec2::new(ROW_INSET, 0.0)),
        selected,
        response.hovered(),
        response.has_focus(),
    );
    let spoken = match badge {
        Some(badge) => format!("{text}, {}", git_badge_label(badge)),
        None => text.clone(),
    };
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, &spoken)
    });
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let mut x = rect.left() + ROW_INSET + indent as f32;
    if let Some(caret) = caret {
        painter.text(
            egui::pos2(x, rect.center().y),
            egui::Align2::LEFT_CENTER,
            caret,
            FontId::proportional(13.0),
            colors.text,
        );
        x += 16.0;
    }
    if let Some(file_icon) = file_icon {
        painter.text(
            egui::pos2(x, rect.center().y),
            egui::Align2::LEFT_CENTER,
            file_icon.glyph,
            FontId::new(15.0, crate::ui::file_icons::family()),
            file_icon.color,
        );
        x += 20.0;
    }
    let badge_width = if badge.is_some() { BADGE_COLUMN } else { 0.0 };
    // A changed entry's name takes its status color, so changes show at a glance.
    let name_color = badge.map_or(colors.text, |badge| {
        crate::ui::theme::change_color(&colors, badge)
    });
    let name = fit_galley(
        ui,
        &text,
        FontId::proportional(13.0),
        name_color,
        rect.right() - ROW_INSET - badge_width - x - 4.0,
    );
    painter.galley(
        egui::pos2(x, rect.center().y - name.size().y / 2.0),
        name,
        name_color,
    );
    if let Some(badge) = badge {
        painter.text(
            egui::pos2(
                rect.right() - ROW_INSET - BADGE_COLUMN / 2.0,
                rect.center().y,
            ),
            egui::Align2::CENTER_CENTER,
            badge,
            FontId::proportional(11.5),
            crate::ui::theme::change_color(&colors, badge),
        );
    }
    response
}
pub(crate) fn file_icon(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
    {
        "rs" | "go" | "c" | "h" | "cpp" | "hpp" | "js" | "ts" | "tsx" | "jsx" => icon::FILE_CODE,
        "toml" | "json" | "yaml" | "yml" => icon::GEAR,
        "md" | "txt" => icon::FILE_TEXT,
        _ => icon::FILE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::view_state::Activity, ui::theme::configure_ui};

    #[test]
    fn changing_a_tab_indicator_preserves_its_identity_and_keyboard_activation() {
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        let mut previous = None;
        for mark in [
            TabMark::Nothing,
            TabMark::Lamp,
            TabMark::Spinner,
            TabMark::Glyph(icon::ERROR, Color32::WHITE),
        ] {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let tab = PanelTab {
                        label: "Codex",
                        active: false,
                        command: Command::AgentSelectProvider(lumen_agent_core::ProviderId::Codex),
                        tooltip: "Status of background chat",
                        indicator: Some(mark),
                    };
                    let response = indicated_tab(ui, &tab, mark);
                    if let Some((id, rect)) = previous {
                        assert_eq!(response.id, id);
                        assert_eq!(response.rect, rect);
                    }
                    previous = Some((response.id, response.rect));
                    response.request_focus();
                });
            });
        }
        let mut activated = false;
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let tab = PanelTab {
                        label: "Codex",
                        active: false,
                        command: Command::AgentSelectProvider(lumen_agent_core::ProviderId::Codex),
                        tooltip: "Status of background chat",
                        indicator: Some(TabMark::Glyph(icon::ERROR, Color32::WHITE)),
                    };
                    activated = indicated_tab(ui, &tab, TabMark::Lamp).clicked();
                });
            },
        );
        assert!(activated);
    }

    #[test]
    fn explorer_rows_expose_name_selection_and_a_keyboard_focus_ring() {
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        ctx.enable_accesskit();
        let id = std::cell::Cell::new(None);
        let run = |focus: Option<egui::Id>| {
            ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let response = explorer_row(ui, "main.rs".into(), 0, true);
                    id.set(Some(response.id));
                    if let Some(focus) = focus {
                        ctx.memory_mut(|memory| memory.request_focus(focus));
                    }
                });
            })
        };
        let mut nodes = Vec::new();
        let mut collect = |output: &egui::FullOutput| {
            if let Some(update) = &output.platform_output.accesskit_update {
                nodes.extend(update.nodes.iter().map(|(_, node)| node.clone()));
            }
        };
        collect(&run(None));
        collect(&run(id.get()));
        let output = run(None);
        collect(&output);
        let accent = crate::ui::theme::Theme::Dark.palette().lamp_line;
        assert!(output.shapes.iter().any(|shape| matches!(
            &shape.shape,
            egui::Shape::Rect(rect) if rect.stroke.color == accent
        )));
        assert!(nodes.iter().any(|node| {
            node.label() == Some("main.rs") && format!("{:?}", node.toggled()) == "Some(True)"
        }));
    }

    #[test]
    fn long_explorer_names_ellipsize_before_the_git_badge_at_every_sidebar_width() {
        let long = "a_very_long_nested_component_file_name_for_the_sidebar.rs";
        for width in [180.0_f32, 240.0, 600.0] {
            let ctx = egui::Context::default();
            configure_ui(&ctx);
            ctx.enable_accesskit();
            let mut row = egui::Rect::NOTHING;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 120.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            row = explorer_row_with_icon(
                                ui,
                                None,
                                None,
                                long.into(),
                                Some('M'),
                                28,
                                false,
                            )
                            .rect;
                        });
                },
            );
            let mut name_right = None;
            let mut badge_left = None;
            for clipped in &output.shapes {
                if let egui::Shape::Text(text) = &clipped.shape {
                    let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                    match text.galley.text() {
                        "M" => badge_left = Some(rect.left()),
                        name if name.starts_with("a_very") => name_right = Some(rect.right()),
                        _ => {}
                    }
                }
            }
            let (name_right, badge_left) = (name_right.expect("name"), badge_left.expect("badge"));
            assert!(
                name_right <= badge_left,
                "{width}: name ends {name_right}, badge starts {badge_left}"
            );
            assert!(
                badge_left + 4.0 <= row.right(),
                "{width}: badge inside the row"
            );
            let spoken: Vec<_> = output
                .platform_output
                .accesskit_update
                .iter()
                .flat_map(|update| update.nodes.iter())
                .filter_map(|(_, node)| node.label().map(str::to_owned))
                .collect();
            assert!(
                spoken.iter().any(|label| label.ends_with(", Modified")),
                "{spoken:?}"
            );
        }
    }

    #[test]
    fn ellipsize_measures_rendered_width_not_characters() {
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        let font = FontId::proportional(11.0);
        let measure = |ui: &egui::Ui, text: &str| {
            ui.fonts_mut(|fonts| {
                fonts
                    .layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE)
                    .size()
                    .x
            })
        };
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert_eq!(ellipsize(ui, "Build", &font, 150.0), "Build");
                let wide = "W".repeat(40);
                let narrow = "i".repeat(40);
                let cut_wide = ellipsize(ui, &wide, &font, 100.0);
                let cut_narrow = ellipsize(ui, &narrow, &font, 100.0);
                for cut in [&cut_wide, &cut_narrow] {
                    assert!(cut.ends_with('…'));
                    assert!(measure(ui, cut) <= 100.0, "{cut} is {}", measure(ui, cut));
                }
                assert!(
                    cut_narrow.chars().count() > cut_wide.chars().count(),
                    "narrow glyphs keep more characters in the same width"
                );
                assert_eq!(ellipsize(ui, "anything", &font, 0.0), "…");
            });
        });
    }

    #[test]
    fn empty_state_gap_shrinks_in_short_panes() {
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        let mut gaps = Vec::new();
        for height in [120.0_f32, 400.0, 1200.0] {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, height),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| gaps.push(empty_state_top(ui)));
                },
            );
        }
        assert!(gaps[0] < gaps[1] && gaps[1] < gaps[2], "{gaps:?}");
        assert!(gaps[0] >= 12.0 && gaps[2] <= 130.0, "{gaps:?}");
    }

    fn tool_frame(
        ctx: &egui::Context,
        on: bool,
        enabled: bool,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(200.0, 100.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(Frame::NONE)
                    .show(ctx, |ui| {
                        tool_button(ui, on, 0.0, |ui| {
                            ui.add_enabled(
                                enabled,
                                egui::Button::new("X")
                                    .frame(false)
                                    .min_size(Vec2::new(26.0, 22.0)),
                            )
                        });
                    });
            },
        )
    }

    fn has_fill(output: &egui::FullOutput, fill: Color32) -> bool {
        fn walk(shape: &egui::Shape, fill: Color32) -> bool {
            match shape {
                egui::Shape::Rect(rect) => rect.fill == fill,
                egui::Shape::Vec(shapes) => shapes.iter().any(|shape| walk(shape, fill)),
                _ => false,
            }
        }
        output
            .shapes
            .iter()
            .any(|clipped| walk(&clipped.shape, fill))
    }

    #[test]
    fn tool_buttons_paint_hover_pressed_and_on_states() {
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        crate::ui::theme::set_reduce_motion(&ctx, true);
        let colors = crate::ui::theme::Theme::Dark.palette();
        let at = egui::pos2(10.0, 10.0);
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let idle = tool_frame(&ctx, false, true, vec![]);
        assert!(!has_fill(&idle, colors.control_hover));
        assert!(!has_fill(&idle, colors.control_on));

        tool_frame(&ctx, false, true, vec![egui::Event::PointerMoved(at)]);
        let hovered = tool_frame(&ctx, false, true, vec![]);
        assert!(has_fill(&hovered, colors.control_hover));

        let pressed = tool_frame(&ctx, false, true, vec![button(true)]);
        assert!(has_fill(&pressed, colors.control_pressed), "pressed fill");
        assert!(!has_fill(&pressed, colors.control_hover));

        let on = tool_frame(
            &ctx,
            true,
            true,
            vec![button(false), egui::Event::PointerGone],
        );
        assert!(has_fill(&on, colors.control_on), "an on toggle is filled");
    }

    fn max_fill_alpha(output: &egui::FullOutput) -> u8 {
        fn walk(shape: &egui::Shape) -> u8 {
            match shape {
                egui::Shape::Rect(rect) => rect.fill.a(),
                egui::Shape::Vec(shapes) => shapes.iter().map(walk).max().unwrap_or(0),
                _ => 0,
            }
        }
        output
            .shapes
            .iter()
            .map(|c| walk(&c.shape))
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn hover_fades_in_unless_motion_is_reduced_and_idle_frames_stay_idle() {
        let at = egui::pos2(10.0, 10.0);
        let full = crate::ui::theme::Theme::Dark.palette().control_hover.a();
        for reduce in [false, true] {
            let ctx = egui::Context::default();
            configure_ui(&ctx);
            crate::ui::theme::set_reduce_motion(&ctx, reduce);
            tool_frame(&ctx, false, true, vec![]);
            tool_frame(&ctx, false, true, vec![egui::Event::PointerMoved(at)]);
            let first = tool_frame(&ctx, false, true, vec![]);
            let alpha = max_fill_alpha(&first);
            if reduce {
                assert_eq!(alpha, full, "reduced motion jumps straight to the fill");
            } else {
                assert!(
                    alpha < full,
                    "the first hover frame is only part way: {alpha}"
                );
            }
        }
        // Nothing moving means nothing asks for another frame.
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        tool_frame(&ctx, false, true, vec![]);
        let idle = tool_frame(&ctx, false, true, vec![]);
        let delay = idle
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|viewport| viewport.repaint_delay);
        assert_eq!(delay, Some(std::time::Duration::MAX), "{delay:?}");
    }

    #[test]
    fn disabled_tool_buttons_show_no_hover_or_pressed_fill() {
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        let colors = crate::ui::theme::Theme::Dark.palette();
        let at = egui::pos2(10.0, 10.0);
        tool_frame(&ctx, false, false, vec![egui::Event::PointerMoved(at)]);
        let output = tool_frame(&ctx, false, false, vec![]);
        assert!(!has_fill(&output, colors.control_hover));
        assert!(!has_fill(&output, colors.control_pressed));
    }

    #[test]
    fn checkbox_box_has_a_visible_border_in_every_theme() {
        for theme in [
            crate::ui::theme::Theme::Dark,
            crate::ui::theme::Theme::Light,
            crate::ui::theme::Theme::HighContrast,
        ] {
            let ctx = egui::Context::default();
            ctx.set_style(egui::Style {
                visuals: crate::ui::theme::visuals(theme),
                ..Default::default()
            });
            let mut value = false;
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    checkbox(ui, &mut value, "Option");
                });
            });
            let border = theme.palette().checkbox_border;
            assert!(
                output.shapes.iter().any(|clipped| matches!(
                    &clipped.shape,
                    egui::Shape::Rect(rect) if rect.stroke.color == border && rect.stroke.width > 0.0
                )),
                "{theme:?}"
            );
        }
    }

    fn click_events(pos: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    #[test]
    fn a_switch_flips_on_click_and_says_its_state() {
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        ctx.enable_accesskit();
        let mut value = false;
        let mut draw = |events| {
            let mut state = None;
            let output = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let response = switch(ui, &mut value, "Word wrap");
                        state = Some((response.rect, response.changed()));
                    });
                },
            );
            let toggled = output
                .platform_output
                .accesskit_update
                .iter()
                .flat_map(|update| update.nodes.iter())
                .find(|(_, node)| node.label() == Some("Word wrap"))
                .map(|(_, node)| format!("{:?}", node.toggled()));
            (state.unwrap(), toggled)
        };
        let ((rect, _), toggled) = draw(vec![]);
        assert_eq!(toggled.as_deref(), Some("Some(False)"));
        draw(click_events(rect.center(), true));
        let ((_, changed), toggled) = draw(click_events(rect.center(), false));
        assert!(changed);
        assert_eq!(toggled.as_deref(), Some("Some(True)"));
    }

    #[test]
    fn a_segment_reports_only_a_new_choice() {
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        let draw = |events| {
            let mut picked = None;
            let output = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        picked = segmented(ui, &["compact", "roomy"], "compact");
                    });
                },
            );
            (picked, output)
        };
        for (label, expected) in [("roomy", Some("roomy")), ("compact", None)] {
            let (_, output) = draw(vec![]);
            let text = text_shape(&output, label);
            let at = egui::Rect::from_min_size(text.pos, text.galley.size()).center();
            draw(click_events(at, true));
            assert_eq!(draw(click_events(at, false)).0, expected);
        }
    }

    fn actions() -> [HeaderAction; 3] {
        [
            HeaderAction {
                glyph: "N",
                tooltip: "New file",
                command: Command::NewFile,
                enabled: true,
            },
            HeaderAction {
                glyph: "O",
                tooltip: "Open file",
                command: Command::OpenFile,
                enabled: true,
            },
            HeaderAction {
                glyph: "F",
                tooltip: "Open folder",
                command: Command::OpenFolder,
                enabled: true,
            },
        ]
    }

    fn header_frame(
        ctx: &egui::Context,
        width: f32,
        title: &str,
        actions: &[HeaderAction],
        events: Vec<egui::Event>,
    ) -> (Option<Command>, egui::FullOutput) {
        let mut clicked = None;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(width, 200.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(Frame::NONE)
                    .show(ctx, |ui| {
                        clicked = panel_header(ui, title, actions);
                        assert!(
                            (ui.cursor().top() - 38.0).abs() < 0.1,
                            "header height must stay fixed: {}",
                            ui.cursor().top()
                        );
                    });
            },
        );
        (clicked, output)
    }

    fn text_shape<'a>(output: &'a egui::FullOutput, text: &str) -> &'a egui::epaint::TextShape {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(shape) if shape.galley.job.text == text => Some(shape),
                _ => None,
            })
            .expect("header text should be rendered")
    }

    #[test]
    fn resizing_keeps_title_left_and_commands_at_the_right_edge() {
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        for width in [180.0, 240.0, 600.0] {
            let (_, output) = header_frame(&ctx, width, "EXPLORER", &actions(), vec![]);
            let title = text_shape(&output, "EXPLORER");
            assert!((title.pos.x - 13.0).abs() < 0.1);
            for (index, glyph) in ["N", "O", "F"].iter().enumerate() {
                let text = text_shape(&output, glyph);
                let center = text.pos.x + text.galley.size().x / 2.0;
                assert!((center - (width - 71.0 + index as f32 * 26.0)).abs() < 0.6);
            }
            assert!(title.pos.x + title.galley.size().x < width - 80.0);
        }
    }

    #[test]
    fn every_sidebar_title_is_left_aligned_without_actions() {
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        for activity in [
            Activity::Explorer,
            Activity::Search,
            Activity::SourceControl,
            Activity::RunDebug,
        ] {
            for width in [180.0, 240.0, 600.0] {
                let (_, output) = header_frame(&ctx, width, activity.title(), &[], vec![]);
                assert!(
                    (text_shape(&output, activity.title()).pos.x - 13.0).abs() < 0.1,
                    "title x: {}",
                    text_shape(&output, activity.title()).pos.x
                );
            }
        }
    }

    #[test]
    fn long_titles_truncate_without_displacing_actions() {
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        let title = "A VERY LONG WORKBENCH PANEL TITLE";
        let (_, output) = header_frame(&ctx, 180.0, title, &actions(), vec![]);
        let text = text_shape(&output, title);
        assert!(text.galley.elided);
        assert!(text.pos.x + text.galley.size().x <= 96.0);
        assert!(text.galley.size().y < 35.0);
        assert!(text_shape(&output, "N").pos.x > 100.0);
    }

    #[test]
    fn header_buttons_dispatch_the_correct_commands_at_each_width() {
        let ctx = egui::Context::default();
        configure_ui(&ctx);
        for width in [180.0, 240.0, 600.0] {
            for (index, expected) in [Command::NewFile, Command::OpenFile, Command::OpenFolder]
                .into_iter()
                .enumerate()
            {
                header_frame(&ctx, width, "EXPLORER", &actions(), vec![]);
                let pos = egui::pos2(width - 71.0 + index as f32 * 26.0, 17.5);
                let button_event = |pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                header_frame(
                    &ctx,
                    width,
                    "EXPLORER",
                    &actions(),
                    vec![egui::Event::PointerMoved(pos), button_event(true)],
                );
                let (clicked, _) = header_frame(
                    &ctx,
                    width,
                    "EXPLORER",
                    &actions(),
                    vec![button_event(false)],
                );
                assert_eq!(clicked, Some(expected));
            }
        }
    }
}
