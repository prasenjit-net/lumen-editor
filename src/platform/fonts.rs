use crate::ui::theme;
use eframe::egui;
use std::fs;

/// Bundled editor font; also the name the settings and the shaper know it by.
pub(crate) const JETBRAINS_MONO: &str = "JetBrains Mono";

pub(crate) fn configure(ctx: &egui::Context) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "lumen-icons".into(),
        egui::FontData::from_static(include_bytes!("../../assets/lumen-icons.ttf")).into(),
    );
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .push("lumen-icons".into());
    fonts.font_data.insert(
        "file-icons".into(),
        egui::FontData::from_static(include_bytes!("../../assets/file-icons.ttf")).into(),
    );
    fonts.families.insert(
        egui::FontFamily::Name("file-icons".into()),
        vec!["file-icons".into()],
    );
    // Use platform fonts when available, retaining embedded fallbacks.
    #[cfg(not(target_os = "windows"))]
    let platform_fonts = [
        (
            "system-ui",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
            egui::FontFamily::Proportional,
        ),
        (
            "editor-mono",
            "/System/Library/Fonts/Menlo.ttc",
            egui::FontFamily::Monospace,
        ),
    ];
    #[cfg(target_os = "windows")]
    let platform_fonts = [
        (
            "system-ui",
            r"C:\Windows\Fonts\segoeui.ttf",
            egui::FontFamily::Proportional,
        ),
        (
            "editor-mono",
            r"C:\Windows\Fonts\consola.ttf",
            egui::FontFamily::Monospace,
        ),
    ];
    for (name, path, family) in platform_fonts {
        if let Ok(bytes) = fs::read(path) {
            fonts
                .font_data
                .insert(name.into(), egui::FontData::from_owned(bytes).into());
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, name.into());
        }
    }
    // The interface font leads; the platform's own font stays behind it for the
    // scripts and symbols the bundled one lacks.
    for (name, bytes) in [
        (
            "ui-regular",
            &include_bytes!("../../assets/fonts/InstrumentSans-Regular.ttf")[..],
        ),
        (
            theme::MEDIUM,
            &include_bytes!("../../assets/fonts/InstrumentSans-Medium.ttf")[..],
        ),
        (
            theme::SEMIBOLD,
            &include_bytes!("../../assets/fonts/InstrumentSans-SemiBold.ttf")[..],
        ),
        (
            JETBRAINS_MONO,
            &include_bytes!("../../assets/fonts/JetBrainsMono-Regular.ttf")[..],
        ),
    ] {
        fonts
            .font_data
            .insert(name.into(), egui::FontData::from_static(bytes).into());
    }
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, "ui-regular".into());
    // Menlo carries the macOS modifier glyphs (shift, option, control) that the
    // proportional fonts lack; use it only as a last-resort fallback.
    #[cfg(target_os = "macos")]
    if fonts.font_data.contains_key("editor-mono") {
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .push("editor-mono".into());
    }
    for weight in [theme::MEDIUM, theme::SEMIBOLD] {
        let mut family = fonts.families[&egui::FontFamily::Proportional].clone();
        family[0] = weight.into();
        fonts
            .families
            .insert(egui::FontFamily::Name(weight.into()), family);
    }
    let mut jetbrains = fonts.families[&egui::FontFamily::Monospace].clone();
    jetbrains.insert(0, JETBRAINS_MONO.into());
    fonts
        .families
        .insert(egui::FontFamily::Name(JETBRAINS_MONO.into()), jetbrains);
    let hack = egui::FontDefinitions::default().families[&egui::FontFamily::Monospace].clone();
    fonts
        .families
        .insert(egui::FontFamily::Name("lumen-hack".into()), hack);
    ctx.set_fonts(fonts.clone());
    theme::enable_font_weights(ctx);
    fonts
}
