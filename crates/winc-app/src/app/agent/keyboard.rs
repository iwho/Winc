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
            if panel.lightbox_image.take().is_some() {
                self.request_redraw();
                return true;
            }
            if panel.find_open {
                panel.find_open = false;
                panel.find_focused = false;
                panel.find_query.clear();
                panel.find_field.set_text("");
                panel.find_current = 0;
                self.request_redraw();
                return true;
            }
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
                .is_some_and(|panel| panel.find_open && panel.find_focused)
            {
                let forward = !self.pointer.modifiers.shift_key();
                if let Some(panel) = &mut self.agent {
                    panel.find_query = panel.find_field.text().to_owned();
                    panel.step_find_match(forward);
                }
                self.request_redraw();
            } else if self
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
            && !cmd
            && !self.pointer.modifiers.shift_key()
            && !self.pointer.modifiers.alt_key()
            && event.logical_key == Key::Named(NamedKey::ArrowUp)
            && self.agent.as_ref().is_some_and(|panel| {
                !panel.history_field_focused()
                    && !panel.elicitation_field_focused()
                    && panel.field.text().is_empty()
            })
        {
            if let Some(panel) = &mut self.agent
                && panel.recall_latest_input()
            {
                self.composer_changed();
                self.reset_blink();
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
        } else if cmd && base == "f" {
            if let Some(panel) = &mut self.agent {
                panel.find_open = true;
                panel.find_focused = true;
                self.request_redraw();
            }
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

#[cfg(test)]
mod tests {
    use crate::app::agent::{Conversation, Panel};
    use winc_agent::{Item, ItemKind, Session, TurnKey};

    #[test]
    fn arrow_up_recalls_latest_message_only_when_composer_is_empty() {
        let mut panel = Panel::new();
        let mut conv = Conversation::new(Session {
            id: "s1".into(),
            cwd: std::path::PathBuf::from("/project"),
            title: String::new(),
            model: None,
            effort: None,
            updated_at: None,
        });
        conv.transcript
            .cards
            .push_back(crate::app::agent::Card::new(
                TurnKey {
                    session: "s1".into(),
                    turn: "t1".into(),
                },
                Item {
                    id: "u1".into(),
                    kind: ItemKind::User,
                    text: "first historical prompt".into(),
                    output: String::new(),
                    files: Vec::new(),
                    file_stats: Vec::new(),
                    status: String::new(),
                    cwd: None,
                    exit_code: None,
                    duration_ms: None,
                },
                true,
            ));
        panel.conversations.insert("s1".into(), conv);
        panel.selected = Some("s1".into());

        // 输入框为空时，即使本进程还没发过消息，也能回填转录中最新一条用户消息。
        assert!(panel.recall_latest_input());
        assert_eq!(panel.field.text(), "first historical prompt");
        assert_eq!(panel.field.caret(), panel.field.text().len());

        // 输入框非空时，不覆盖现有草稿。
        panel.field.set_text("draft in progress");
        assert!(!panel.recall_latest_input());
        assert_eq!(panel.field.text(), "draft in progress");

        // 有更新的 submitted 消息时，清空后按上优先回填最新一条。
        panel.conversations.get_mut("s1").unwrap().last_submission =
            Some(crate::app::agent::QueuedMessage {
                text: "latest submitted prompt".into(),
                attachments: Vec::new(),
                images: Vec::new(),
            });
        panel.field.set_text("");
        assert!(panel.recall_latest_input());
        assert_eq!(panel.field.text(), "latest submitted prompt");
    }
}
