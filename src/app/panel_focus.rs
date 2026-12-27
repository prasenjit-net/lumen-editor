//! Moving the keyboard between the parts of the workbench. These few Alt shortcuts
//! work everywhere, including from a focused terminal, which gets all other keys.
use super::LumenApp;
use super::command::Command;
use super::terminal_keys::canvas_id;
use super::view_state::{Activity, ExplorerSelection};
use eframe::egui::{self, Event, Key};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Panel {
    Sidebar,
    Editor,
    Terminal,
    Agents,
}

const SHORTCUTS: [(Key, Panel); 4] = [
    (Key::Num1, Panel::Sidebar),
    (Key::Num2, Panel::Editor),
    (Key::Num3, Panel::Terminal),
    (Key::Num4, Panel::Agents),
];

impl Panel {
    pub(crate) fn shortcut(self) -> &'static str {
        match self {
            Self::Sidebar => "Alt+1",
            Self::Editor => "Alt+2",
            Self::Terminal => "Alt+3",
            Self::Agents => "Alt+4",
        }
    }
}

/// Take a panel shortcut and the character it would type out of the frame's input.
/// With `option_types`, some layouts need Option+number for `#`, `@` or `|`; there
/// the character wins, since it may be impossible to type otherwise.
fn take_shortcut(events: &mut Vec<Event>, option_types: bool) -> Option<Panel> {
    let (index, panel) = events.iter().enumerate().find_map(|(index, event)| {
        let Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } = event
        else {
            return None;
        };
        let only_alt = modifiers.alt && !(modifiers.ctrl || modifiers.shift || modifiers.command);
        let (_, panel) = SHORTCUTS
            .iter()
            .find(|(bound, _)| only_alt && bound == key)?;
        Some((index, *panel))
    })?;
    if let Some(Event::Text(text)) = events.get(index + 1) {
        if option_types && text.is_ascii() {
            return None;
        }
        events.remove(index + 1);
    }
    events.remove(index);
    Some(panel)
}

impl LumenApp {
    pub(crate) fn handle_panel_shortcuts(&mut self, ctx: &egui::Context) {
        if self.keyboard_is_claimed(ctx) {
            return;
        }
        let option_types = cfg!(target_os = "macos");
        if let Some(panel) = ctx.input_mut(|input| take_shortcut(&mut input.events, option_types)) {
            self.execute(Command::FocusPanel(panel), ctx);
        }
    }

    /// Dialogs and the command bar own the keyboard while they are open.
    pub(super) fn keyboard_is_claimed(&self, ctx: &egui::Context) -> bool {
        self.view.navigation.mode.is_some()
            || ctx.memory(|memory| memory.top_modal_layer().is_some())
    }

    pub(super) fn focus_panel(&mut self, panel: Panel, ctx: &egui::Context) {
        if panel == Panel::Agents && !self.view.settings.boolean("agent.enabled") {
            // Says why nothing opens; the keyboard stays where it is.
            self.toggle_agent_panel();
            return;
        }
        // Whatever had the keyboard gives it up even if the new panel has no field.
        ctx.memory_mut(|memory| {
            if let Some(id) = memory.focused() {
                memory.surrender_focus(id);
            }
        });
        self.view.explorer_focused = false;
        match panel {
            Panel::Sidebar => self.focus_sidebar(),
            Panel::Editor if self.view.settings.open => self.view.settings.focus_search = true,
            // Nothing is open: do not take the keyboard when something is, later.
            Panel::Editor => self.view.focus_editor = self.editor.active().is_some(),
            Panel::Terminal => {
                self.execute(Command::ShowTerminal, ctx);
                ctx.memory_mut(|memory| memory.request_focus(canvas_id()));
            }
            Panel::Agents => {
                if !self.view.agents.open {
                    self.toggle_agent_panel();
                }
                self.view.agent_panel.request_focus();
            }
        }
        ctx.request_repaint();
    }

    fn focus_sidebar(&mut self) {
        self.view.sidebar_visible = true;
        match self.view.activity {
            Activity::Explorer => {
                // The tree has no focused widget; this flag directs keys at it.
                self.view.explorer_focused = true;
                if self.view.explorer_selection.is_none() {
                    self.view.explorer_selection = self
                        .editor
                        .workspace
                        .clone()
                        .map(ExplorerSelection::Directory);
                }
            }
            Activity::Search => self.view.workspace_search.focus_query = true,
            Activity::SourceControl => self.view.source_control.commit_focus = true,
            Activity::RunDebug => self.view.focus_sidebar_tab = true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Modifiers;

    fn press(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn only_alt_and_one_of_four_numbers_moves_the_keyboard() {
        for (key, panel) in SHORTCUTS {
            let mut events = vec![press(key, Modifiers::ALT), Event::Text("1".into())];
            assert_eq!(take_shortcut(&mut events, false), Some(panel));
            assert!(events.is_empty(), "nothing is typed as well");
        }
        for (key, modifiers) in [
            (Key::Num5, Modifiers::ALT),
            (Key::Num1, Modifiers::NONE),
            (Key::Num1, Modifiers::ALT | Modifiers::SHIFT),
            (Key::Num1, Modifiers::ALT | Modifiers::CTRL),
            (Key::ArrowLeft, Modifiers::ALT),
        ] {
            let mut events = vec![press(key, modifiers)];
            assert_eq!(
                take_shortcut(&mut events, false),
                None,
                "{modifiers:?} {key:?}"
            );
            assert_eq!(events.len(), 1);
        }
    }

    #[test]
    fn a_layout_that_types_with_option_and_a_number_still_can() {
        let mut special = vec![press(Key::Num1, Modifiers::ALT), Event::Text("¡".into())];
        assert_eq!(take_shortcut(&mut special, true), Some(Panel::Sidebar));
        assert!(special.is_empty());
        let mut hash = vec![press(Key::Num3, Modifiers::ALT), Event::Text("#".into())];
        assert_eq!(take_shortcut(&mut hash, true), None);
        assert_eq!(hash.len(), 2, "the character is typed");
    }
}
