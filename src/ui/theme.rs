use eframe::egui::{self, Color32, CornerRadius, FontId, Shadow, Stroke, TextStyle, Vec2};
/// Resolved colors are passed through the UI's visuals, including scoped editor overrides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Theme {
    Dark,
    Light,
    HighContrast,
}

/// Text size for metadata, secondary labels and compact controls (the most common
/// size in the workbench).
pub(crate) const META_SIZE: f32 = 11.0;
/// Text size for section headings inside pages such as Settings.
pub(crate) const SECTION_HEADING_SIZE: f32 = 16.0;

/// Corner radii, in points: panes, then buttons and inputs, then rows in a list.
pub(crate) const PANE_RADIUS: u8 = 10;
pub(crate) const CONTROL_RADIUS: u8 = 7;
pub(crate) const ROW_RADIUS: u8 = 6;

/// Lumen's color roles. Yellow (`lamp*`) marks where you are: the selected row,
/// the active tab, focus and anything waiting for you. Blue (`accent`, `info`)
/// marks what you can do or what is running. Keep the two apart.
#[derive(Clone, Copy)]
pub(crate) struct Palette {
    /// The window behind the panes: top bar, status line and gutters.
    pub(crate) canvas: Color32,
    /// Editor and code backgrounds.
    pub(crate) bg: Color32,
    /// Side, bottom and agent panes.
    pub(crate) panel: Color32,
    /// One step above a pane: inputs, cards, hovered rows, floating surfaces.
    pub(crate) raise: Color32,
    /// Two steps above a pane: secondary buttons, badges, key caps.
    pub(crate) over: Color32,
    pub(crate) text: Color32,
    pub(crate) muted: Color32,
    pub(crate) border: Color32,
    /// Edge of surfaces that float above the workbench (popups, dialogs, menus).
    pub(crate) float_border: Color32,
    /// Yellow as a fill: a waiting dot, a search match.
    pub(crate) lamp: Color32,
    /// Yellow as a line: focus rings, active-tab and selected-row marks. Darker
    /// than `lamp` on white, where the fill color would be too faint to see.
    pub(crate) lamp_line: Color32,
    /// Yellow as text or a glyph.
    pub(crate) lamp_text: Color32,
    /// The selected row: a wash of the lamp over a pane.
    pub(crate) active: Color32,
    /// Selected text.
    pub(crate) selection: Color32,
    /// Fill of the one primary action in a view.
    pub(crate) accent: Color32,
    /// Text on a control filled with `accent`; pair them, never reach for plain white.
    pub(crate) on_accent: Color32,
    /// Fill for destructive confirmation buttons and the text drawn on it.
    pub(crate) danger: Color32,
    pub(crate) on_danger: Color32,
    /// Dim layer drawn over the workbench behind a blocking dialog.
    pub(crate) scrim: Color32,
    pub(crate) hover: Color32,
    /// Fills for icon-only controls: pointer over, pointer down, and a toggle
    /// that is on (with its inset edge). Translucent so they work on any pane.
    pub(crate) control_hover: Color32,
    pub(crate) control_pressed: Color32,
    pub(crate) control_on: Color32,
    pub(crate) control_on_edge: Color32,
    /// Ordinary text buttons (idle, hover, pressed); the accent fill stays for
    /// the one primary action in a view.
    pub(crate) button_secondary: Color32,
    pub(crate) button_secondary_hover: Color32,
    pub(crate) button_secondary_pressed: Color32,
    /// A disabled control is neutral; it never keeps a faded semantic color.
    pub(crate) disabled_fg: Color32,
    pub(crate) checkbox_border: Color32,
    pub(crate) input: Color32,
    pub(crate) diff_removed_bg: Color32,
    pub(crate) diff_added_bg: Color32,
    pub(crate) diff_removed_text: Color32,
    pub(crate) diff_added_text: Color32,
    pub(crate) diff_removed_highlight: Color32,
    pub(crate) diff_added_highlight: Color32,
    pub(crate) error: Color32,
    pub(crate) warning: Color32,
    pub(crate) success: Color32,
    /// Blue as text, a glyph or a spinner: links, folders, modified files, work
    /// in progress.
    pub(crate) info: Color32,
    /// Subtle per-provider identity colours for History rows and provider tabs.
    pub(crate) codex: Color32,
    pub(crate) claude: Color32,
}

/// `0xRRGGBB` as a color, so the palettes below read like the design they match.
const fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

impl Theme {
    pub(crate) fn resolve(choice: &str, system: Option<egui::Theme>) -> Self {
        match choice {
            "light" | "lumen-light" => Self::Light,
            "high-contrast" | "lumen-high-contrast" => Self::HighContrast,
            "system" if system == Some(egui::Theme::Light) => Self::Light,
            _ => Self::Dark,
        }
    }
    pub(crate) fn scheme(self) -> &'static str {
        match self {
            Self::Dark => "lumen-dark",
            Self::Light => "lumen-light",
            Self::HighContrast => "lumen-high-contrast",
        }
    }
    pub(crate) fn palette(self) -> Palette {
        match self {
            Self::Dark => Palette {
                canvas: hex(0x0e1014),
                bg: hex(0x171a20),
                panel: hex(0x171a20),
                raise: hex(0x1f232b),
                over: hex(0x282d37),
                text: hex(0xdde1e9),
                muted: hex(0x8e96a6),
                border: hex(0x2a2f3a),
                float_border: hex(0x3a4150),
                lamp: hex(0xffc94a),
                lamp_line: hex(0xffc94a),
                lamp_text: hex(0xffd265),
                active: hex(0x2e2c24),
                selection: hex(0x2c4c75),
                accent: hex(0x2070d8),
                on_accent: Color32::WHITE,
                danger: hex(0xc93c35),
                on_danger: Color32::WHITE,
                scrim: Color32::from_rgba_unmultiplied(7, 8, 11, 176),
                hover: hex(0x1f232b),
                control_hover: Color32::from_white_alpha(18),
                control_pressed: Color32::from_white_alpha(34),
                control_on: Color32::from_rgba_unmultiplied(255, 201, 74, 30),
                control_on_edge: Color32::from_rgba_unmultiplied(255, 201, 74, 150),
                button_secondary: hex(0x282d37),
                button_secondary_hover: hex(0x3c414b),
                button_secondary_pressed: hex(0x1f232b),
                disabled_fg: hex(0x6b7383),
                checkbox_border: hex(0x6a7386),
                input: hex(0x1f232b),
                diff_removed_bg: hex(0x312529),
                diff_added_bg: hex(0x1f2e2d),
                diff_removed_text: hex(0xff7d74),
                diff_added_text: hex(0x5fcf98),
                diff_removed_highlight: hex(0x583638),
                diff_added_highlight: hex(0x2a493f),
                error: hex(0xff7d74),
                warning: hex(0xf0a95b),
                success: hex(0x5fcf98),
                info: hex(0x4f9dff),
                codex: hex(0x58c9a8),
                claude: hex(0xe2946b),
            },
            Self::Light => Palette {
                canvas: hex(0xdfe3e8),
                bg: Color32::WHITE,
                panel: Color32::WHITE,
                raise: hex(0xf3f5f7),
                over: hex(0xe6e9ee),
                text: hex(0x1a1f28),
                muted: hex(0x586172),
                border: hex(0xdde1e7),
                float_border: hex(0xbcc3ce),
                lamp: hex(0xf5b51b),
                lamp_line: hex(0x855a00),
                lamp_text: hex(0x855a00),
                active: hex(0xfff5de),
                selection: hex(0xc4daf4),
                accent: hex(0x0a5fc9),
                on_accent: Color32::WHITE,
                danger: hex(0xc02b25),
                on_danger: Color32::WHITE,
                scrim: Color32::from_rgba_unmultiplied(26, 31, 40, 102),
                hover: hex(0xf3f5f7),
                control_hover: Color32::from_black_alpha(15),
                control_pressed: Color32::from_black_alpha(31),
                control_on: Color32::from_rgba_unmultiplied(255, 201, 74, 60),
                control_on_edge: hex(0x855a00),
                button_secondary: hex(0xe6e9ee),
                button_secondary_hover: hex(0xd0d3d8),
                button_secondary_pressed: hex(0xcfd4dc),
                disabled_fg: hex(0x858d9b),
                checkbox_border: hex(0x788294),
                input: hex(0xf3f5f7),
                diff_removed_bg: hex(0xfbeded),
                diff_added_bg: hex(0xe6f4ed),
                diff_removed_text: hex(0xb02621),
                diff_added_text: hex(0x11703f),
                diff_removed_highlight: hex(0xf4ccca),
                diff_added_highlight: hex(0xbae1ce),
                error: hex(0xb02621),
                warning: hex(0x935200),
                success: hex(0x11703f),
                info: hex(0x0a5fc9),
                codex: hex(0x0d7156),
                claude: hex(0x9c4b25),
            },
            Self::HighContrast => Palette {
                canvas: Color32::BLACK,
                bg: Color32::BLACK,
                panel: Color32::BLACK,
                raise: hex(0x0c0c0c),
                over: hex(0x262626),
                text: Color32::WHITE,
                muted: hex(0xd6d6d6),
                border: hex(0x8a8a8a),
                float_border: Color32::WHITE,
                lamp: hex(0xffd84a),
                lamp_line: hex(0xffd84a),
                lamp_text: hex(0xffe27a),
                active: hex(0x332b0f),
                selection: hex(0x1f4f80),
                accent: hex(0x7ec1ff),
                on_accent: Color32::BLACK,
                danger: hex(0xff9d96),
                on_danger: Color32::BLACK,
                scrim: Color32::from_black_alpha(204),
                hover: hex(0x262626),
                control_hover: Color32::from_white_alpha(40),
                control_pressed: Color32::from_white_alpha(64),
                control_on: Color32::TRANSPARENT,
                control_on_edge: hex(0xffd84a),
                button_secondary: hex(0x0c0c0c),
                button_secondary_hover: hex(0x262626),
                button_secondary_pressed: hex(0x404040),
                disabled_fg: hex(0x969696),
                checkbox_border: Color32::WHITE,
                input: hex(0x0c0c0c),
                diff_removed_bg: hex(0x331f1e),
                diff_added_bg: hex(0x173023),
                diff_removed_text: hex(0xff9d96),
                diff_added_text: hex(0x73f0ae),
                diff_removed_highlight: hex(0x613c39),
                diff_added_highlight: hex(0x27523b),
                error: hex(0xff9d96),
                warning: hex(0xffbe70),
                success: hex(0x73f0ae),
                info: hex(0x7ec1ff),
                codex: hex(0x7af0cc),
                claude: hex(0xffb08a),
            },
        }
    }
}

pub(crate) fn current(visuals: &egui::Visuals) -> Theme {
    if !visuals.dark_mode {
        Theme::Light
    } else if visuals.panel_fill == Color32::BLACK {
        Theme::HighContrast
    } else {
        Theme::Dark
    }
}
/// Wash behind the line holding the caret: the lamp, faint enough to read code on.
pub(crate) fn current_line(colors: &Palette) -> Color32 {
    colors.lamp.gamma_multiply(0.09)
}

/// Color of a Git status letter in change rows; reuses the semantic palette.
pub(crate) fn change_color(colors: &Palette, marker: char) -> Color32 {
    match marker {
        'A' | 'U' | '?' => colors.success,
        'D' => colors.error,
        '!' => colors.warning,
        _ => colors.info,
    }
}

pub(crate) fn palette(visuals: &egui::Visuals) -> Palette {
    current(visuals).palette()
}

pub(crate) fn editor_theme(scheme: &str, visuals: &egui::Visuals) -> Theme {
    if scheme == "workbench" {
        current(visuals)
    } else {
        Theme::resolve(scheme, None)
    }
}

pub(crate) fn syntax_palette(scheme: &str) -> lumen_editor_surface::SyntaxPalette {
    match scheme {
        "lumen-light" => lumen_editor_surface::SyntaxPalette {
            comment: hex(0x626d7d),
            string: hex(0x3c7420),
            number: hex(0xad4514),
            keyword: hex(0x0b55b8),
            type_name: hex(0x08766a),
            function: hex(0x855800),
            property: hex(0xa82f72),
            tag: hex(0x0b55b8),
        },
        "lumen-high-contrast" => lumen_editor_surface::SyntaxPalette {
            comment: hex(0xc0c0c0),
            string: hex(0xbff09c),
            number: hex(0xffb994),
            keyword: hex(0x8fc4ff),
            type_name: hex(0x7df0df),
            function: hex(0xffe08a),
            property: hex(0xffaed6),
            tag: hex(0x8fc4ff),
        },
        _ => lumen_editor_surface::SyntaxPalette {
            comment: hex(0x8a93a6),
            string: hex(0xa8d38d),
            number: hex(0xf3a680),
            keyword: hex(0x7fb4ff),
            type_name: hex(0x6fd3c4),
            function: hex(0xffd88a),
            property: hex(0xe79dc2),
            tag: hex(0x7fb4ff),
        },
    }
}

/// Tell every animated control whether the user asked for no motion.
pub(crate) fn set_reduce_motion(ctx: &egui::Context, reduce: bool) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("lumen_reduce_motion"), reduce));
    let scrolling = if reduce {
        egui::style::ScrollAnimation::none()
    } else {
        egui::style::ScrollAnimation::default()
    };
    if ctx.style().scroll_animation != scrolling {
        ctx.all_styles_mut(|style| style.scroll_animation = scrolling);
    }
}

/// How long a fade should take: `seconds`, or zero when motion is reduced.
pub(crate) fn motion_time(ctx: &egui::Context, seconds: f32) -> f32 {
    let reduce = ctx
        .data(|data| data.get_temp::<bool>(egui::Id::new("lumen_reduce_motion")))
        .unwrap_or(false);
    if reduce { 0.0 } else { seconds }
}

/// Ring the text field that has the keyboard. egui draws that edge in the color
/// of selected text, which cannot also be the lamp. Fields that mark their own
/// container (`skip_input_focus`) and the code editor are left alone.
pub(crate) fn paint_input_focus(ctx: &egui::Context) {
    let Some(id) = ctx.memory(|memory| memory.focused()) else {
        return;
    };
    let skipped = ctx.data(|data| data.get_temp::<egui::Id>(egui::Id::new("lumen_no_ring")));
    if skipped == Some(id) || egui::text_edit::TextEditState::load(ctx, id).is_none() {
        return;
    }
    let Some(field) = ctx.read_response(id) else {
        return;
    };
    let color = palette(&ctx.style().visuals).lamp_line;
    ctx.layer_painter(field.layer_id)
        .with_clip_rect(field.interact_rect.expand(1.0))
        .rect_stroke(
            field.rect,
            CONTROL_RADIUS,
            Stroke::new(1.0_f32, color),
            egui::StrokeKind::Inside,
        );
}

/// The field `id` sits in a container that shows focus itself.
pub(crate) fn skip_input_focus(ctx: &egui::Context, id: egui::Id) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("lumen_no_ring"), id));
}

/// Height of a row in lists and trees: compact unless the user chose roomy.
pub(crate) const COMPACT_ROW: f32 = 27.0;
pub(crate) const ROOMY_ROW: f32 = 33.0;

pub(crate) fn set_roomy_rows(ctx: &egui::Context, roomy: bool) {
    let height = if roomy { ROOMY_ROW } else { COMPACT_ROW };
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("lumen_row_height"), height));
}

pub(crate) fn row_height(ctx: &egui::Context) -> f32 {
    ctx.data(|data| data.get_temp(egui::Id::new("lumen_row_height")))
        .unwrap_or(COMPACT_ROW)
}

/// Font families of the bundled interface font's heavier weights.
pub(crate) const MEDIUM: &str = "ui-medium";
pub(crate) const SEMIBOLD: &str = "ui-semibold";

/// Record that the weight families exist. Asking egui for an unknown family
/// panics, and contexts without the platform fonts (tests) do not have them.
pub(crate) fn enable_font_weights(ctx: &egui::Context) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("lumen_font_weights"), true));
}

fn weighted(ctx: &egui::Context, family: &'static str, size: f32) -> FontId {
    if ctx
        .data(|data| data.get_temp(egui::Id::new("lumen_font_weights")))
        .unwrap_or(false)
    {
        FontId::new(size, egui::FontFamily::Name(family.into()))
    } else {
        FontId::proportional(size)
    }
}

/// Names of controls and active items.
pub(crate) fn medium(ctx: &egui::Context, size: f32) -> FontId {
    weighted(ctx, MEDIUM, size)
}

/// Panel titles and headings.
pub(crate) fn semibold(ctx: &egui::Context, size: f32) -> FontId {
    weighted(ctx, SEMIBOLD, size)
}

pub(crate) fn configure_ui(ctx: &egui::Context) {
    configure_theme(ctx, Theme::Dark, false);
}

pub(crate) fn configure_theme(ctx: &egui::Context, theme: Theme, follow_system: bool) {
    ctx.set_theme(if theme == Theme::Light {
        egui::ThemePreference::Light
    } else {
        egui::ThemePreference::Dark
    });
    ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(if follow_system {
        egui::SystemTheme::SystemDefault
    } else if theme == Theme::Light {
        egui::SystemTheme::Light
    } else {
        egui::SystemTheme::Dark
    }));
    let mut style = egui::Style {
        visuals: egui::Visuals::dark(),
        ..Default::default()
    };
    style.spacing.item_spacing = Vec2::new(6.0, 0.0);
    style.spacing.button_padding = Vec2::new(8.0, 3.0);
    style.spacing.interact_size = Vec2::new(20.0, 24.0);
    style.interaction.resize_grab_radius_side = 5.0;
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(11.0));
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(13.0));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::proportional(12.5));
    style
        .text_styles
        .insert(TextStyle::Heading, FontId::proportional(18.0));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::monospace(13.5));

    style.visuals = visuals(theme);
    ctx.set_style(style);
}

pub(crate) fn visuals(theme: Theme) -> egui::Visuals {
    let colors = theme.palette();
    let mut result = if theme == Theme::Light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    let visuals = &mut result;
    visuals.panel_fill = colors.bg;
    visuals.window_fill = colors.raise;
    visuals.window_stroke = Stroke::new(1.0_f32, colors.float_border);
    visuals.window_corner_radius = CornerRadius::same(PANE_RADIUS);
    visuals.menu_corner_radius = CornerRadius::same(PANE_RADIUS);
    // Floating surfaces read as raised above the workbench through a soft drop
    // shadow; the light theme needs a gentler one.
    let float_shadow = Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if theme == Theme::Light { 70 } else { 140 }),
    };
    visuals.window_shadow = float_shadow;
    visuals.popup_shadow = float_shadow;
    visuals.selection.bg_fill = colors.selection;
    visuals.selection.stroke = Stroke::new(1.0_f32, colors.text);
    visuals.text_edit_bg_color = Some(colors.input);
    visuals.extreme_bg_color = colors.bg;
    visuals.weak_text_color = Some(colors.muted);
    visuals.hyperlink_color = colors.info;
    // egui draws its own error and warning text (validation, DragValue limits) from
    // these; keep them on the workbench palette.
    visuals.error_fg_color = colors.error;
    visuals.warn_fg_color = colors.warning;
    // Text fields use noninteractive visuals when idle. Define all five states
    // so buttons, inputs, menus and selections share the same palette and radius.
    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.bg_fill = colors.input;
        widget.weak_bg_fill = Color32::TRANSPARENT;
        widget.bg_stroke = Stroke::NONE;
        widget.fg_stroke = Stroke::new(1.0_f32, colors.text);
        widget.corner_radius = CornerRadius::same(CONTROL_RADIUS);
        widget.expansion = 0.0;
    }
    visuals.widgets.noninteractive.fg_stroke.color = colors.muted;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, colors.border);
    visuals.widgets.inactive.weak_bg_fill = colors.button_secondary;
    visuals.widgets.hovered.bg_fill = colors.hover;
    visuals.widgets.hovered.weak_bg_fill = colors.button_secondary_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::NONE;
    visuals.widgets.active.bg_fill = colors.over;
    visuals.widgets.active.weak_bg_fill = colors.button_secondary_pressed;
    visuals.widgets.active.bg_stroke = Stroke::NONE;
    if theme == Theme::HighContrast {
        // Fills are invisible on black; the border carries every state.
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, colors.border);
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, colors.text);
    }
    visuals.widgets.open.bg_fill = colors.over;
    visuals.widgets.open.weak_bg_fill = colors.over;
    visuals.widgets.open.bg_stroke.color = colors.float_border;
    result
}

pub(crate) fn terminal_indexed_color(index: u8, color_scheme: &str, colors: Palette) -> Color32 {
    if color_scheme == "light" && index < 16 {
        const LIGHT: [Color32; 16] = [
            Color32::BLACK,
            Color32::from_rgb(170, 0, 0),
            Color32::from_rgb(0, 110, 0),
            Color32::from_rgb(120, 90, 0),
            Color32::from_rgb(0, 0, 170),
            Color32::from_rgb(150, 0, 150),
            Color32::from_rgb(0, 105, 115),
            Color32::from_gray(100),
            Color32::from_gray(80),
            Color32::from_rgb(190, 0, 0),
            Color32::from_rgb(0, 125, 0),
            Color32::from_rgb(135, 95, 0),
            Color32::from_rgb(0, 70, 190),
            Color32::from_rgb(155, 0, 155),
            Color32::from_rgb(0, 110, 125),
            Color32::from_gray(55),
        ];
        return LIGHT[index as usize];
    }
    if color_scheme == "high_contrast" {
        return HIGH_CONTRAST
            .get(index as usize)
            .copied()
            .unwrap_or(colors.text);
    }
    const ANSI: [Color32; 16] = [
        Color32::from_rgb(0, 0, 0),
        Color32::from_rgb(205, 49, 49),
        Color32::from_rgb(13, 188, 121),
        Color32::from_rgb(229, 229, 16),
        Color32::from_rgb(36, 114, 200),
        Color32::from_rgb(188, 63, 188),
        Color32::from_rgb(17, 168, 205),
        Color32::from_rgb(229, 229, 229),
        Color32::from_rgb(102, 102, 102),
        Color32::from_rgb(241, 76, 76),
        Color32::from_rgb(35, 209, 139),
        Color32::from_rgb(245, 245, 67),
        Color32::from_rgb(59, 142, 234),
        Color32::from_rgb(214, 112, 214),
        Color32::from_rgb(41, 184, 219),
        Color32::from_rgb(255, 255, 255),
    ];
    ANSI.get(index as usize).copied().unwrap_or(colors.text)
}

const HIGH_CONTRAST: [Color32; 16] = [
    Color32::BLACK,
    Color32::from_rgb(255, 85, 85),
    Color32::from_rgb(80, 255, 128),
    Color32::from_rgb(255, 255, 85),
    Color32::from_rgb(100, 170, 255),
    Color32::from_rgb(255, 110, 255),
    Color32::from_rgb(85, 255, 255),
    Color32::from_rgb(235, 235, 235),
    Color32::from_rgb(125, 125, 125),
    Color32::from_rgb(255, 120, 120),
    Color32::from_rgb(120, 255, 160),
    Color32::from_rgb(255, 255, 120),
    Color32::from_rgb(130, 190, 255),
    Color32::from_rgb(255, 150, 255),
    Color32::from_rgb(120, 255, 255),
    Color32::WHITE,
];

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Color32, b: Color32) -> f32 {
        let luminance = |color: Color32| {
            let channel = |c: u8| {
                let c = c as f32 / 255.0;
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn schemes_pair_readable_syntax_and_surfaces() {
        for theme in [Theme::Dark, Theme::Light, Theme::HighContrast] {
            let colors = theme.palette();
            let syntax = syntax_palette(theme.scheme());
            for foreground in [
                colors.text,
                colors.muted,
                syntax.comment,
                syntax.string,
                syntax.number,
                syntax.keyword,
                syntax.type_name,
                syntax.function,
                syntax.property,
                syntax.tag,
            ] {
                assert!(
                    contrast(foreground, colors.bg) >= 4.5,
                    "{theme:?}: {foreground:?}"
                );
            }
            assert!(contrast(colors.text, colors.active) >= 4.5);
            for status in [colors.error, colors.warning] {
                assert!(
                    contrast(status, colors.panel) >= 4.5,
                    "{theme:?}: {status:?}"
                );
            }
            assert_eq!(current(&visuals(theme)), theme);
        }
    }

    /// The caret's line keeps code, its number and the notes after it readable.
    #[test]
    fn the_current_line_wash_keeps_its_text_readable_in_every_theme() {
        for theme in [Theme::Dark, Theme::Light, Theme::HighContrast] {
            let colors = theme.palette();
            let line = colors.bg.blend(current_line(&colors));
            assert_ne!(line, colors.bg);
            for (name, foreground) in [
                ("text", colors.text),
                ("line number", colors.lamp_text),
                ("blame", colors.muted),
                ("error", colors.error),
                ("warning", colors.warning),
                ("information", colors.info),
            ] {
                let ratio = contrast(foreground, line);
                assert!(ratio >= 4.5, "{theme:?}: {name} on the line: {ratio:.2}");
            }
        }
    }

    #[test]
    fn action_and_title_strip_text_meet_the_contrast_target_in_every_theme() {
        for theme in [Theme::Dark, Theme::Light, Theme::HighContrast] {
            let colors = theme.palette();
            let pairs = [
                ("action text on accent", colors.on_accent, colors.accent),
                ("action text on danger", colors.on_danger, colors.danger),
                ("muted on panel", colors.muted, colors.panel),
                ("muted on canvas", colors.muted, colors.canvas),
                ("text on canvas", colors.text, colors.canvas),
                ("muted on a raised surface", colors.muted, colors.raise),
                ("text on a button", colors.text, colors.button_secondary),
                (
                    "text on a hovered button",
                    colors.text,
                    colors.button_secondary_hover,
                ),
                ("muted on a badge", colors.muted, colors.over),
                ("lamp text on canvas", colors.lamp_text, colors.canvas),
                (
                    "lamp text on a selected row",
                    colors.lamp_text,
                    colors.active,
                ),
                ("text on selected text", colors.text, colors.selection),
                ("warning on canvas", colors.warning, colors.canvas),
                ("error on canvas", colors.error, colors.canvas),
                ("success on canvas", colors.success, colors.canvas),
                ("action on canvas", colors.info, colors.canvas),
                ("action on a raised surface", colors.info, colors.raise),
                ("Claude on canvas", colors.claude, colors.canvas),
                ("Codex on canvas", colors.codex, colors.canvas),
            ];
            for (name, foreground, background) in pairs {
                let ratio = contrast(foreground, background);
                assert!(ratio >= 4.5, "{theme:?}: {name} is {ratio:.2}:1");
            }
            // Lines and rings carry state without text: 3:1 is enough, but needed.
            for (name, surface) in [
                ("canvas", colors.canvas),
                ("pane", colors.panel),
                ("raised", colors.raise),
                ("selected row", colors.active),
            ] {
                let ratio = contrast(colors.lamp_line, surface);
                assert!(
                    ratio >= 3.0,
                    "{theme:?}: lamp line on {name} is {ratio:.2}:1"
                );
            }
            let ratio = contrast(colors.checkbox_border, colors.panel);
            assert!(ratio >= 3.0, "{theme:?}: checkbox edge is {ratio:.2}:1");
        }
    }

    #[test]
    fn code_stays_readable_on_the_current_line_and_in_diffs() {
        for theme in [Theme::Dark, Theme::Light, Theme::HighContrast] {
            let colors = theme.palette();
            let syntax = syntax_palette(theme.scheme());
            for ink in [syntax.comment, syntax.keyword, syntax.string, colors.text] {
                for surface in [colors.active, colors.diff_added_bg, colors.diff_removed_bg] {
                    let ratio = contrast(ink, surface);
                    assert!(ratio >= 4.5, "{theme:?}: {ink:?} on {surface:?} {ratio:.2}");
                }
            }
        }
    }

    #[test]
    fn change_colors_stay_readable_on_the_panel_and_the_selection() {
        for theme in [Theme::Dark, Theme::Light, Theme::HighContrast] {
            let colors = theme.palette();
            for marker in ['M', 'A', 'U', 'D', '!', 'S', '?'] {
                let tint = change_color(&colors, marker);
                for (surface, name) in [(colors.panel, "panel"), (colors.active, "selection")] {
                    let ratio = contrast(tint, surface);
                    assert!(ratio >= 4.5, "{theme:?} {marker} on {name}: {ratio:.2}");
                }
            }
        }
    }

    #[test]
    fn egui_semantic_text_colors_follow_the_palette_in_every_theme() {
        for theme in [Theme::Dark, Theme::Light, Theme::HighContrast] {
            let visuals = visuals(theme);
            let colors = theme.palette();
            assert_eq!(visuals.error_fg_color, colors.error, "{theme:?}");
            assert_eq!(visuals.warn_fg_color, colors.warning, "{theme:?}");
        }
    }

    #[test]
    fn explicit_editor_override_does_not_change_context_or_widget_identity() {
        use crate::app::LumenApp;
        let ctx = egui::Context::default();
        configure_theme(&ctx, Theme::HighContrast, false);
        let mut app = LumenApp::default();
        app.editor.new_file();
        app.view.focus_editor = true;
        app.view.settings.user.persisted.insert(
            "editor.color_scheme".into(),
            lumen_settings_core::Value::Choice("lumen-light".into()),
        );
        let mut output = None;
        for _ in 0..2 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 600.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    app.render_component(ctx, |workbench| workbench.editor(ctx));
                },
            ));
        }
        assert_eq!(current(&ctx.style().visuals), Theme::HighContrast);
        assert!(output.unwrap().shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Rect(rect) if rect.fill == Color32::WHITE && rect.rect.height() > 100.0)));
        assert!(!app.editor.files[0].dirty);
        assert!(ctx.memory(
            |memory| memory.has_focus(crate::app::editor_action::text_widget_id(
                app.editor.files[0].id
            ))
        ));
    }

    #[test]
    fn reduced_motion_stops_fades_and_scrolling() {
        let ctx = egui::Context::default();
        for reduce in [true, false] {
            set_reduce_motion(&ctx, reduce);
            assert_eq!(motion_time(&ctx, 0.2) == 0.0, reduce);
            let still = ctx.style().scroll_animation == egui::style::ScrollAnimation::none();
            assert_eq!(still, reduce);
        }
    }

    #[test]
    fn named_code_schemes_have_distinct_keyword_colors_and_safe_default() {
        assert_ne!(
            syntax_palette("lumen-dark").keyword,
            syntax_palette("lumen-light").keyword
        );
        assert_ne!(
            syntax_palette("lumen-light").keyword,
            syntax_palette("lumen-high-contrast").keyword
        );
        assert_eq!(
            syntax_palette("unknown").keyword,
            syntax_palette("lumen-dark").keyword
        );
    }
}
