use super::{Control, DefaultValue, SectionSchema, Setting};
/// A setting for the whole window; none of these can differ between documents.
const fn appearance(
    id: &'static str,
    name: &'static str,
    help: &'static str,
    aliases: &'static str,
    default: DefaultValue,
    control: Control,
) -> Setting {
    Setting {
        id,
        default,
        name,
        category: "Appearance",
        help,
        aliases,
        control,
        document: false,
    }
}

pub(crate) const SCHEMA: SectionSchema = SectionSchema {
    title: "Appearance",
    validate: None,
    settings: &[
        appearance(
            "workbench.theme",
            "Color Theme",
            "Choose dark, light, high contrast, or follow the system appearance.",
            "colors colour accessibility contrast system",
            DefaultValue::Choice("dark"),
            Control::Choice(&["dark", "light", "high-contrast", "system"]),
        ),
        appearance(
            "workbench.ui_scale",
            "UI Scale",
            "Scale the whole workbench relative to native display scaling.",
            "zoom accessibility size",
            DefaultValue::Number(1.0),
            Control::Number(0.75, 2.0),
        ),
        appearance(
            "workbench.density",
            "Row Height",
            "How tightly lists and trees are packed.",
            "density compact roomy spacing list tree",
            DefaultValue::Choice("compact"),
            Control::Choice(&["compact", "roomy"]),
        ),
        appearance(
            "workbench.quiet_results",
            "Keep Routine Results Quiet",
            "Report saves, pushes and other routine results in the status line only. Turn off to also get a notification.",
            "notifications toast messages status feedback",
            DefaultValue::Bool(true),
            Control::Bool,
        ),
        appearance(
            "workbench.reduce_motion",
            "Reduce Motion",
            "Show hover, toggle and notification changes at once instead of fading them, and jump instead of gliding when a list scrolls. Spinners still turn.",
            "animation transitions accessibility motion",
            DefaultValue::Bool(false),
            Control::Bool,
        ),
    ],
};
