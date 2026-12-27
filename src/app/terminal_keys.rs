//! Keyboard input for a focused terminal: the integrated one, or a task that
//! reads from a pseudo-terminal. It is taken before anything else in the frame
//! looks at it, so Find, popups and side panels cannot react to the same keys.
use super::LumenApp;
use super::command::Command;
use super::task_runs::RunId;
use eframe::egui::{self, Event, Key, Modifiers};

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

fn route(event: &Event, held: Modifiers, popup_open: bool) -> Route {
    let ctrl = held.ctrl && !held.mac_cmd;
    match event {
        Event::Text(text) if text.is_empty() => Route::Leave,
        Event::Text(text) | Event::Paste(text) => Route::Send(text.clone().into_bytes()),
        // Windows and Linux report Ctrl+C and Ctrl+X only as clipboard events. With
        // Shift, or from the menu, they still mean the clipboard.
        Event::Copy if ctrl && !held.shift => Route::Send(vec![0x03]),
        Event::Cut if ctrl && !held.shift => Route::Send(vec![0x18]),
        Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => {
            let toggles_terminal = *key == Key::Backtick && modifiers.ctrl;
            // Shells do not use Command, so those shortcuts stay with Lumen.
            if modifiers.mac_cmd || toggles_terminal || (popup_open && *key == Key::Escape) {
                Route::Leave
            } else {
                key_bytes(*key, *modifiers).map_or(Route::Drop, Route::Send)
            }
        }
        _ => Route::Leave,
    }
}

fn key_bytes(key: Key, modifiers: Modifiers) -> Option<Vec<u8>> {
    if modifiers.ctrl {
        // Ctrl+A to Ctrl+Z are the bytes 1 to 26.
        let name = key.name().as_bytes();
        return match name {
            [letter @ b'A'..=b'Z'] => Some(vec![letter - b'A' + 1]),
            _ => None,
        };
    }
    let bytes: &[u8] = match key {
        Key::Enter => b"\r",
        Key::Backspace => b"\x7f",
        Key::Tab if modifiers.shift => b"\x1b[Z",
        Key::Tab => b"\t",
        Key::Escape => b"\x1b",
        Key::ArrowUp => b"\x1b[A",
        Key::ArrowDown => b"\x1b[B",
        Key::ArrowRight => b"\x1b[C",
        Key::ArrowLeft => b"\x1b[D",
        Key::Home => b"\x1b[H",
        Key::End => b"\x1b[F",
        Key::Delete => b"\x1b[3~",
        Key::PageUp => b"\x1b[5~",
        Key::PageDown => b"\x1b[6~",
        _ => return None,
    };
    Some(bytes.to_vec())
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
        if self.view.navigation.mode.is_some()
            || ctx.memory(|memory| memory.top_modal_layer().is_some())
        {
            return;
        }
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
            let mut bytes = Vec::new();
            input
                .events
                .retain(|event| match route(event, held, popup_open) {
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
