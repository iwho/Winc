use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use crate::app::{App, Focus};

impl App {
    /// Handles Agent panel Escape/completion interception before global shortcuts.
    pub(in crate::app) fn on_key_agent_pre(&mut self, key: &Key, cmd: bool) -> bool {
        if self.focus != Focus::Agent {
            return false;
        }
        if *key == Key::Named(NamedKey::Escape)
            && let Some(panel) = &mut self.agent
        {
            if panel.cancel_workspace_prompt() {
                self.request_redraw();
                return true;
            }
            if std::mem::take(&mut panel.permissions_open)
                || std::mem::take(&mut panel.worktree_open)
            {
                self.request_redraw();
                return true;
            }
            if let Some(elicit) = panel.elicitation_mut()
                && elicit.focused_field.take().is_some()
            {
                self.ime.field_preedit.clear();
                self.request_redraw();
                return true;
            }
            if panel.cancel_history_input() {
                self.ime.field_preedit.clear();
                self.request_redraw();
                return true;
            }
        }
        self.ime.field_preedit.is_empty() && !cmd && self.agent_completion_key(key)
    }

    pub(super) fn dismiss_agent(&mut self) {
        if self.agent_split.open {
            self.toggle_agent_split();
        } else {
            self.toggle_agent();
        }
    }

    /// Handles keyboard input when focus is inside the Agent panel.
    pub(in crate::app) fn on_key_agent(&mut self, event: &KeyEvent, base: &str, cmd: bool) {
        if event.logical_key == Key::Named(NamedKey::Enter) && self.ime.field_preedit.is_empty() {
            if self
                .agent
                .as_ref()
                .is_some_and(|panel| panel.history_field_focused())
            {
                let open_target = if let Some(panel) = &mut self.agent {
                    if panel.history_ui.renaming.is_some() {
                        panel.commit_rename_session();
                        None
                    } else {
                        panel.first_filtered_history()
                    }
                } else {
                    None
                };
                if let Some((backend, id)) = open_target {
                    self.open_agent_history_session(backend, id);
                }
                self.request_redraw();
            } else if self
                .agent
                .as_ref()
                .is_some_and(|panel| panel.elicitation_field_focused())
            {
                if let Some(panel) = &mut self.agent {
                    panel.submit_elicitation();
                }
                self.request_redraw();
            } else if self.pointer.modifiers.shift_key() {
                self.edit_field(|field| field.insert("\n"));
            } else {
                self.agent_send();
            }
        } else if event.logical_key == Key::Named(NamedKey::Escape)
            && self.ime.field_preedit.is_empty()
        {
            if !event.repeat {
                self.dismiss_agent();
            }
        } else if self.ime.field_preedit.is_empty()
            && matches!(
                event.logical_key,
                Key::Named(NamedKey::PageUp | NamedKey::PageDown)
            )
        {
            if let Some(panel) = &mut self.agent {
                let direction = if event.logical_key == Key::Named(NamedKey::PageUp) {
                    -1.0
                } else {
                    1.0
                };
                panel.scroll_viewport(direction * (panel.viewport.h - 24.0).max(24.0));
                self.request_redraw();
            }
        } else if self.ime.field_preedit.is_empty()
            && self.pointer.modifiers.alt_key()
            && matches!(
                event.logical_key,
                Key::Named(NamedKey::ArrowUp | NamedKey::ArrowDown)
            )
        {
            self.edit_field(|field| {
                field.recall(event.logical_key == Key::Named(NamedKey::ArrowUp))
            });
        } else if cmd && base == "c" {
            if !self.copy_agent_text() {
                self.on_key_field(event, base, cmd);
            }
        } else if cmd && base == "v" {
            self.paste();
        } else {
            self.on_key_field(event, base, cmd);
        }
    }
}
