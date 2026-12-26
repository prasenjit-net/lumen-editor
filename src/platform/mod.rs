//! Desktop-specific integrations, isolated from document workflows.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) mod native_menu;

pub(crate) mod editor_fonts;
pub(crate) mod fonts;
#[cfg(target_os = "macos")]
pub(crate) mod window_buttons;
