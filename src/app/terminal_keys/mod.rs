//! Keyboard input for a focused terminal: the integrated one, or a task that
//! reads from a pseudo-terminal. It is taken before anything else in the frame
//! looks at it, so Find, popups and side panels cannot react to the same keys.
use super::LumenApp;
use super::command::Command;
use super::task_runs::RunId;
use eframe::egui::{self, Event, Key, Modifiers};
use lumen_terminal_core::InputMode;

mod encode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TerminalTarget {
    Shell,
    Task(RunId),
}

/// Both kinds of terminal share one canvas; only one is ever shown.
pub(crate) fn canvas_id() -> egui::Id {
    egui::Id::new("terminal_canvas")
}

/// Stop egui from using Tab, the arrow keys and Escape to move focus away. Call it
/// every frame, after anything that may request focus, which resets the filter.
pub(crate) fn hold_focus(ctx: &egui::Context) {
    ctx.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            canvas_id(),
            egui::EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: true,
            },
        );
    });
}

enum Route {
    Send(Vec<u8>),
    /// Belongs to the terminal, which has no code for it.
    Drop,
    /// Belongs to the workbench or to egui.
    Leave,
}

/// What decides how one frame's events are read.
struct Keyboard {
    mode: InputMode,
    /// Modifiers held during the frame, for clipboard events, which carry none.
    held: Modifiers,
    /// Alt was held for the latest key; its text, if any, follows it.
    alt: bool,
    popup_open: bool,
    /// On macOS, Option types characters and moves by words.
    mac: bool,
}

impl Keyboard {
    fn route(&mut self, event: &Event) -> Route {
        let ctrl = self.held.ctrl && !self.held.mac_cmd;
        match event {
            Event::Text(text) if text.is_empty() => Route::Leave,
            // Elsewhere Alt+letter reaches a shell as an escape character and the letter.
            Event::Text(text) if self.alt && !self.mac => {
                Route::Send(format!("\x1b{text}").into_bytes())
            }
            Event::Text(text) => Route::Send(text.clone().into_bytes()),
            Event::Paste(text) => Route::Send(encode::paste_bytes(text, self.mode)),
            // Windows and Linux report Ctrl+C and Ctrl+X only as clipboard events. With
            // Shift, or from the menu, they still mean the clipboard.
            Event::Copy if ctrl && !self.held.shift => Route::Send(vec![0x03]),
            Event::Cut if ctrl && !self.held.shift => Route::Send(vec![0x18]),
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                self.alt = modifiers.alt;
                let toggles_terminal = *key == Key::Backtick && modifiers.ctrl;
                let closes_popup = self.popup_open && *key == Key::Escape;
                // Shells do not use Command, so those shortcuts stay with Lumen.
                if modifiers.mac_cmd || toggles_terminal || closes_popup {
                    return Route::Leave;
                }
                encode::key_bytes(*key, *modifiers, self.mode, self.mac)
                    .map_or(Route::Drop, Route::Send)
            }
            _ => Route::Leave,
        }
    }
}

impl LumenApp {
    /// The terminal that has the keyboard, if one does.
    pub(crate) fn focused_terminal(&self, ctx: &egui::Context) -> Option<TerminalTarget> {
        if !ctx.memory(|memory| memory.has_focus(canvas_id())) {
            return None;
        }
        if self.view.terminal.open {
            return Some(TerminalTarget::Shell);
        }
        let runs = &self.view.task_runs;
        let run = runs.panel_open.then(|| runs.selected_run()).flatten()?;
        run.accepts_input().then_some(TerminalTarget::Task(run.id))
    }

    /// Send the frame's keyboard input to the focused terminal, removing it from
    /// the frame. Dialogs and the command bar come first: they own the keyboard.
    pub(crate) fn take_terminal_input(&mut self, target: TerminalTarget, ctx: &egui::Context) {
        // The Explorer keeps its own "active" flag, which would otherwise direct
        // Delete and Enter at the selected file once the terminal loses focus.
        self.view.explorer_focused = false;
        if self.keyboard_is_claimed(ctx) {
            return;
        }
        let mode = match target {
            TerminalTarget::Shell => self
                .view
                .terminal
                .emulator
                .as_ref()
                .map(lumen_terminal_core::Terminal::input_mode),
            TerminalTarget::Task(run) => self.view.task_runs.get(run).map(|run| run.input_mode()),
        }
        .unwrap_or_default();
        let popup_open = egui::Popup::is_any_open(ctx);
        let bytes = ctx.input_mut(|input| {
            // A quick tap can release Ctrl before the frame starts; the key's own
            // release event still says that it was held.
            let held = input
                .events
                .iter()
                .filter_map(|event| match event {
                    Event::Key { modifiers, .. } => Some(*modifiers),
                    _ => None,
                })
                .fold(input.modifiers, |held, modifiers| held | modifiers);
            let mut keyboard = Keyboard {
                mode,
                held,
                alt: input.modifiers.alt,
                popup_open,
                mac: cfg!(target_os = "macos"),
            };
            let mut bytes = Vec::new();
            input.events.retain(|event| match keyboard.route(event) {
                Route::Send(mut sent) => {
                    bytes.append(&mut sent);
                    false
                }
                Route::Drop => false,
                Route::Leave => true,
            });
            bytes
        });
        if bytes.is_empty() {
            return;
        }
        let command = match target {
            TerminalTarget::Shell => Command::SendTerminalInput(bytes),
            TerminalTarget::Task(run) => Command::SendTaskInput(run, bytes),
        };
        self.execute(command, ctx);
    }
}
