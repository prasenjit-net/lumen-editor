//! Debug-only screenshot capture for visual checks and before/after baselines.
//!
//! Set `LUMEN_CAPTURE=/path/to/shot.png` (optionally `LUMEN_CAPTURE_FRAMES=n`, the
//! number of frames to let the layout settle, default 20) and launch Lumen on a
//! disposable folder, e.g. `LUMEN_CAPTURE=/tmp/a.png lumen-editor /tmp/fixture`.
//! `LUMEN_CAPTURE_COMMANDS=settings,theme_light,palette` runs those commands first,
//! one per frame, and `LUMEN_CAPTURE_SIZE=1060x700` sets the window size (menu ids plus `problems`, `agents`, `changes`, `tasks`, `bottom`, `chat`, `history`, `stashes`, `tags`, `branches`, `clone`, `task_editor`; `open:<path>` opens a file; `text:abc` types
//! `abc` into whatever has focus, e.g. the palette's search box; `chat:<n>` opens saved
//! session `n` and `send:<n>` sends its draft). The window is
//! captured once, written as a PNG, and the app exits. Never point it
//! at a real workspace or profile: the capture shows whatever is on screen.
use crate::app::command::Command;
use eframe::egui;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
};

const DEFAULT_FRAMES: u32 = 20;

/// Window size asked for a capture (`LUMEN_CAPTURE_SIZE=480x700`). It may be
/// smaller than a window can be dragged, to check how the layout gives way.
pub(crate) fn window_size() -> Option<[f32; 2]> {
    std::env::var_os("LUMEN_CAPTURE")?;
    parse_size(&std::env::var("LUMEN_CAPTURE_SIZE").ok()?)
}

fn parse_size(text: &str) -> Option<[f32; 2]> {
    let (width, height) = text.split_once('x')?;
    let size = [width.parse().ok()?, height.parse().ok()?];
    size.iter()
        .all(|side: &f32| (100.0..=8000.0).contains(side))
        .then_some(size)
}

/// One scripted step before the screenshot.
pub(crate) enum Step {
    Command(Command),
    /// Typed into the focused widget, as if from the keyboard.
    Text(String),
}

/// Frames to wait before the first command so the window has laid out once.
const START_DELAY: u32 = 4;

pub(crate) struct Capture {
    path: PathBuf,
    frames_left: u32,
    requested: bool,
    commands: VecDeque<Step>,
    delay: u32,
}

impl Capture {
    /// A capture request from the environment, if one is set.
    pub(crate) fn from_env() -> Option<Self> {
        Self::from_values(
            std::env::var_os("LUMEN_CAPTURE")?.into(),
            std::env::var("LUMEN_CAPTURE_FRAMES").ok().as_deref(),
            std::env::var("LUMEN_CAPTURE_COMMANDS").ok().as_deref(),
        )
    }

    fn from_values(path: PathBuf, frames: Option<&str>, commands: Option<&str>) -> Option<Self> {
        if path.as_os_str().is_empty() {
            return None;
        }
        Some(Self {
            path,
            frames_left: frames
                .and_then(|frames| frames.parse().ok())
                .unwrap_or(DEFAULT_FRAMES),
            requested: false,
            commands: commands
                .unwrap_or_default()
                .split(',')
                .filter_map(|name| command_named(name.trim()))
                .collect(),
            delay: START_DELAY,
        })
    }

    /// Call once per frame: runs any scripted commands (returned for the app to
    /// execute), counts frames, asks for the screenshot, then saves it and closes
    /// the window when it arrives.
    pub(crate) fn update(&mut self, ctx: &egui::Context) -> Option<Step> {
        if !self.requested {
            if self.delay > 0 {
                self.delay -= 1;
                ctx.request_repaint();
                return None;
            }
            if let Some(command) = self.commands.pop_front() {
                ctx.request_repaint();
                return Some(command);
            }
            if self.frames_left > 0 {
                self.frames_left -= 1;
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                self.requested = true;
            }
            ctx.request_repaint();
            return None;
        }
        let image = ctx.input(|input| {
            input.events.iter().find_map(|event| match event {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(image) = image {
            match save_png(&self.path, &image) {
                Ok(()) => crate::services::logger::info(
                    "capture",
                    &format!("Saved {}", self.path.display()),
                ),
                Err(error) => crate::services::logger::error("capture", &error),
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            ctx.request_repaint();
        }
        None
    }
}

/// A step by capture name: typed text, a few panel toggles, otherwise a menu id.
fn command_named(name: &str) -> Option<Step> {
    if let Some(text) = name.strip_prefix("text:") {
        return Some(Step::Text(text.to_owned()));
    }
    // A file, with a path relative to the opened folder or absolute.
    if let Some(path) = name.strip_prefix("open:") {
        return Some(Step::Command(Command::OpenPath(path.into())));
    }
    // An existing chat by its session number, for screenshots of a saved conversation,
    // and sending its draft, to show how the agent responds.
    if let Some(session) = name.strip_prefix("chat:") {
        return session
            .parse()
            .ok()
            .map(|id| Step::Command(Command::OpenChat(lumen_agent_core::SessionId(id))));
    }
    if let Some(session) = name.strip_prefix("send:") {
        return session
            .parse()
            .ok()
            .map(|id| Step::Command(Command::ChatSend(lumen_agent_core::SessionId(id))));
    }
    match name {
        "problems" => Some(Command::ToggleProblems),
        "agents" => Some(Command::ToggleAgentPanel),
        "changes" => Some(Command::ActivateActivity(
            crate::app::view_state::Activity::SourceControl,
        )),
        "tasks" => Some(Command::ActivateActivity(
            crate::app::view_state::Activity::RunDebug,
        )),
        "inline" => Some(Command::ToggleInlineDiff),
        "notifications" => Some(Command::ShowNotifications),
        "tests" => Some(Command::ShowTests),
        "run" => Some(Command::RunDefaultTask("test")),
        "branches" => Some(Command::OpenBranchDialog),
        "clone" => Some(Command::OpenCloneDialog),
        "history" => Some(Command::OpenHistoryDialog),
        "stashes" => Some(Command::OpenStashDialog),
        "tags" => Some(Command::OpenTagsDialog(None)),
        "task_editor" => Some(Command::NewTaskEditor(lumen_task_core::Scope::User)),
        "bottom" => Some(Command::ToggleBottomPanel),
        "diff" => Some(Command::ShowSourceDiff(
            "src/parser.rs".into(),
            crate::services::source_control::DiffSide::Working,
        )),
        "claude" => Some(Command::NativeNewSession(
            lumen_agent_core::ProviderId::Claude,
        )),
        "chat" => Some(Command::NativeNewSession(
            lumen_agent_core::ProviderId::Codex,
        )),
        other => Command::from_menu_id(other),
    }
    .map(Step::Command)
}

/// Writes beside the target and renames, so a script waiting for the file never
/// reads a half-written PNG.
fn save_png(path: &Path, image: &egui::ColorImage) -> Result<(), String> {
    let mut partial = path.as_os_str().to_owned();
    partial.push(".partial");
    let partial = PathBuf::from(partial);
    let fail =
        |error: &dyn std::fmt::Display| format!("Could not write {}: {error}", path.display());
    image::save_buffer_with_format(
        &partial,
        image.as_raw(),
        image.size[0] as u32,
        image.size[1] as u32,
        image::ColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .map_err(|error| fail(&error))?;
    std::fs::rename(&partial, path).map_err(|error| fail(&error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_png_round_trips_its_size_and_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.png");
        let image = egui::ColorImage::new([3, 2], vec![egui::Color32::from_rgb(10, 20, 30); 6]);
        save_png(&path, &image).unwrap();
        assert!(!dir.path().join("shot.png.partial").exists());
        let read = image::open(&path).unwrap().to_rgba8();
        assert_eq!((read.width(), read.height()), (3, 2));
        assert_eq!(read.get_pixel(1, 1).0, [10, 20, 30, 255]);
    }

    #[test]
    fn window_sizes_are_width_by_height_and_sane() {
        assert_eq!(parse_size("480x700"), Some([480.0, 700.0]));
        for bad in ["480", "x700", "0x0", "nanx700", "90000x700"] {
            assert_eq!(parse_size(bad), None, "{bad}");
        }
    }

    #[test]
    fn chats_are_opened_and_sent_by_session_number() {
        let command = |name: &str| match command_named(name) {
            Some(Step::Command(command)) => Some(command),
            _ => None,
        };
        let session = lumen_agent_core::SessionId(3);
        assert_eq!(command("chat:3"), Some(Command::OpenChat(session)));
        assert_eq!(command("send:3"), Some(Command::ChatSend(session)));
        assert_eq!(command("send:x"), None);
    }

    #[test]
    fn environment_values_choose_the_path_and_frame_count() {
        assert!(Capture::from_values("".into(), None, None).is_none());
        let capture = Capture::from_values("/tmp/a.png".into(), Some("5"), None).unwrap();
        assert_eq!(capture.frames_left, 5);
        let capture = Capture::from_values("/tmp/a.png".into(), Some("nonsense"), None).unwrap();
        assert_eq!(capture.frames_left, DEFAULT_FRAMES);
    }

    #[test]
    fn the_request_waits_for_the_settle_frames_then_asks_once() {
        let ctx = egui::Context::default();
        let mut capture = Capture::from_values("/tmp/a.png".into(), Some("2"), None).unwrap();
        for _ in 0..START_DELAY + 2 {
            capture.update(&ctx);
            assert!(!capture.requested);
        }
        capture.update(&ctx);
        assert!(capture.requested);
    }

    #[test]
    fn text_steps_carry_what_to_type() {
        let capture =
            Capture::from_values("/tmp/a.png".into(), None, Some("palette,text:sav as")).unwrap();
        assert!(matches!(&capture.commands[1], Step::Text(text) if text == "sav as"));
    }

    #[test]
    fn scripted_commands_run_one_per_frame_before_the_screenshot_is_requested() {
        let ctx = egui::Context::default();
        let mut capture = Capture::from_values(
            "/tmp/a.png".into(),
            Some("0"),
            Some("settings, theme_light, nonsense, problems"),
        )
        .unwrap();
        assert_eq!(capture.commands.len(), 3, "unknown names are skipped");
        let mut ran = Vec::new();
        for _ in 0..START_DELAY + 4 {
            if let Some(command) = capture.update(&ctx) {
                ran.push(command);
            }
        }
        assert_eq!(ran.len(), 3);
        assert!(matches!(ran[0], Step::Command(Command::Settings)));
        assert!(matches!(ran[2], Step::Command(Command::ToggleProblems)));
        assert!(capture.requested);
    }
}
