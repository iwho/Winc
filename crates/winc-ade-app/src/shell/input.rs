//! 输入提交、新建 Bot 确认、键盘输入与滚轮事件处理。

use crate::*;

impl WincAdeShell {
    pub(crate) fn submit_composer(&mut self, ctx: &mut HostContext<'_>) {
        let text = self.composer.text().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let Some(session_id) = self.snapshot.active_session.clone() else {
            ctx.actions
                .notices
                .push("Start or select a session first".to_owned());
            return;
        };
        self.composer.set_text("");
        self.send_cmd(
            RuntimeCommand::SendPrompt {
                session_id,
                text,
                model: None,
                effort: None,
                permissions: PermissionMode::default(),
                plan_mode: false,
            },
            ctx,
        );
    }

    pub(crate) fn confirm_create_bot(&mut self, ctx: &mut HostContext<'_>) {
        let Some(draft) = self.bot_modal.take() else {
            return;
        };
        let raw_name = draft.name.text().trim().to_owned();
        let name = if raw_name.is_empty() {
            t!("ade-bot-default-name").to_owned()
        } else {
            raw_name
        };
        if self.bots_repo_url.is_some() && self.bots_auto_sync {
            self.bot_sync_dirty = true;
            let _ = self.bot_sync_timer.send(Duration::from_secs(5));
        }
        let root = self.active_bots_root();
        if let Some(edit_id) = draft.editing_bot_id {
            if let Some(rec) = self.bot_records.iter_mut().find(|b| b.id == edit_id) {
                rec.name = name;
                rec.avatar = draft.avatar;
                rec.color = draft.color;
                rec.backend = draft.backend;
                rec.workspace_dir = draft.workspace_dir;
                rec.system_prompt = draft.prompt.text().trim().to_owned();
                rec.memory_enabled = draft.memory_enabled;
                let _ = ensure_bot_workspace(&root, rec);
                let updated = bot_entry_from_record(rec);
                if let Some(entry) = self.bots.iter_mut().find(|b| b.id == edit_id) {
                    let prev_collapsed = entry.collapsed;
                    *entry = updated;
                    entry.collapsed = prev_collapsed;
                }
            }
            self.pending_folder = None;
            self.focus = FocusTarget::None;
            let _ = self
                .runtime
                .send(RuntimeCommand::SaveBots(self.bot_records.clone()));
            self.request_schedule_reload();
            ctx.actions.request_redraw = true;
            return;
        }
        let id_num = self.next_bot_seq;
        self.next_bot_seq += 1;
        let now = now_secs();
        let bot_id = format!("bot-{id_num}");
        let rec = BotRecord {
            id: bot_id.clone(),
            name,
            avatar: draft.avatar,
            color: draft.color,
            backend: draft.backend,
            workspace_dir: draft.workspace_dir,
            system_prompt: draft.prompt.text().trim().to_owned(),
            memory_enabled: draft.memory_enabled,
            sessions: Vec::new(),
            created_at: now,
        };
        self.bots.push(bot_entry_from_record(&rec));
        self.bot_records.push(rec);
        self.bots_collapsed = false;
        self.pending_folder = None;
        self.view = MainView::Session;
        self.focus = FocusTarget::None;
        let _ = self
            .runtime
            .send(RuntimeCommand::SaveBots(self.bot_records.clone()));
        self.request_schedule_reload();
        self.handle_hit(HitTarget::AddBotSession(bot_id), ctx);
        ctx.actions.request_redraw = true;
    }

    pub(crate) fn active_field_mut(&mut self) -> Option<&mut TextField> {
        match self.focus {
            FocusTarget::HomeName => self.home_tree.edit.as_mut().map(|e| &mut e.2),
            FocusTarget::Search => Some(&mut self.search),
            FocusTarget::Composer => Some(&mut self.composer),
            FocusTarget::WorktreeBranch => Some(&mut self.wt_branch),
            FocusTarget::BotSyncUrl => self.bot_sync_modal.as_mut().map(|m| &mut m.url),
            FocusTarget::BotName => self.bot_modal.as_mut().map(|m| &mut m.name),
            FocusTarget::BotPrompt => self.bot_modal.as_mut().map(|m| &mut m.prompt),
            FocusTarget::None => None,
        }
    }

    pub(crate) fn handle_key_event(
        &mut self,
        event: &winit::event::KeyEvent,
        ctx: &mut HostContext<'_>,
    ) -> EventFlow {
        if event.state != ElementState::Pressed {
            return if self.bot_sync_modal.is_some() {
                EventFlow::Handled
            } else {
                EventFlow::PassToHost
            };
        }
        if self.bot_sync_modal.is_some() {
            match event.logical_key {
                Key::Named(NamedKey::Escape) => {
                    self.handle_hit(HitTarget::BotSyncCancel, ctx);
                    ctx.actions.request_redraw = true;
                    return EventFlow::Handled;
                }
                Key::Named(NamedKey::Enter) => {
                    self.save_bot_sync_modal();
                    ctx.actions.request_redraw = true;
                    return EventFlow::Handled;
                }
                _ => {}
            }
        }
        if self.focus == FocusTarget::HomeName {
            let action = match event.logical_key {
                Key::Named(NamedKey::Escape) => Some(HitTarget::HomeCancel),
                Key::Named(NamedKey::Enter) => Some(HitTarget::HomeApply),
                _ => None,
            };
            if let Some(target) = action {
                self.handle_hit(target, ctx);
                ctx.actions.request_redraw = true;
                return EventFlow::Handled;
            }
            if matches!(self.home_tree.edit, Some((HomeAction::Delete, _, _))) {
                return EventFlow::Handled;
            }
        }
        let ctrl = self.modifiers.control_key() || self.modifiers.super_key();
        let shift = self.modifiers.shift_key();

        if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
            if self.focus != FocusTarget::None {
                if self.focus == FocusTarget::WorktreeBranch {
                    self.wt_input_project = None;
                } else if self.focus == FocusTarget::Search && self.search.text().trim().is_empty()
                {
                    self.search_open = false;
                }
                self.focus = FocusTarget::None;
                self.ime_preedit = None;
                ctx.actions.request_redraw = true;
                return EventFlow::Handled;
            }
            if self.client_picker_open
                || self.wt_client_picker.is_some()
                || self.wt_menu_project.is_some()
            {
                self.client_picker_open = false;
                self.wt_client_picker = None;
                self.wt_menu_project = None;
                ctx.actions.request_redraw = true;
                return EventFlow::Handled;
            }
            if self.bot_menu.is_some() {
                self.bot_menu = None;
                ctx.actions.request_redraw = true;
                return EventFlow::Handled;
            }
            if self.bot_modal.is_some() {
                self.bot_modal = None;
                self.pending_folder = None;
                self.focus = FocusTarget::None;
                ctx.actions.request_redraw = true;
                return EventFlow::Handled;
            }
            if self.pending_remove.is_some() {
                self.pending_remove = None;
                ctx.actions.request_redraw = true;
                return EventFlow::Handled;
            }
            return EventFlow::PassToHost;
        }

        if self.focus == FocusTarget::None {
            return EventFlow::PassToHost;
        }

        if ctrl && let Key::Character(c) = &event.logical_key {
            match c.as_str().to_ascii_lowercase().as_str() {
                "a" => {
                    if let Some(field) = self.active_field_mut() {
                        field.select_all();
                        ctx.actions.request_redraw = true;
                        return EventFlow::Handled;
                    }
                }
                "c" => {
                    if let Some(field) = self.active_field_mut() {
                        let selected = field.selected_text().to_owned();
                        if !selected.is_empty() {
                            ctx.clipboard.set_text(selected);
                        }
                        return EventFlow::Handled;
                    }
                }
                "v" => {
                    if let Some(pasted) = ctx.clipboard.get_text()
                        && let Some(field) = self.active_field_mut()
                    {
                        field.insert(&pasted);
                        ctx.actions.request_redraw = true;
                        return EventFlow::Handled;
                    }
                }
                _ => {}
            }
        }

        match &event.logical_key {
            Key::Named(NamedKey::Enter) => {
                if self.focus == FocusTarget::BotName {
                    self.confirm_create_bot(ctx);
                    return EventFlow::Handled;
                }
                if self.focus == FocusTarget::BotPrompt {
                    if ctrl {
                        self.confirm_create_bot(ctx);
                    } else if let Some(modal) = self.bot_modal.as_mut() {
                        modal.prompt.insert("\n");
                        ctx.actions.request_redraw = true;
                    }
                    return EventFlow::Handled;
                }
                if self.focus == FocusTarget::Composer {
                    if shift {
                        self.composer.insert("\n");
                    } else {
                        self.submit_composer(ctx);
                    }
                    ctx.actions.request_redraw = true;
                    return EventFlow::Handled;
                }
                if self.focus == FocusTarget::WorktreeBranch
                    && let Some(repo) = self.selected_project.clone()
                {
                    self.handle_hit(HitTarget::CreateWorktree(repo), ctx);
                    return EventFlow::Handled;
                }
            }
            Key::Named(NamedKey::Backspace) => {
                if let Some(field) = self.active_field_mut() {
                    field.delete(Unit::Char, false);
                    ctx.actions.request_redraw = true;
                    return EventFlow::Handled;
                }
            }
            Key::Named(NamedKey::Delete) => {
                if let Some(field) = self.active_field_mut() {
                    field.delete(Unit::Char, true);
                    ctx.actions.request_redraw = true;
                    return EventFlow::Handled;
                }
            }
            Key::Named(NamedKey::ArrowLeft) => {
                if let Some(field) = self.active_field_mut() {
                    field.move_caret(Unit::Char, false, shift);
                    ctx.actions.request_redraw = true;
                    return EventFlow::Handled;
                }
            }
            Key::Named(NamedKey::ArrowRight) => {
                if let Some(field) = self.active_field_mut() {
                    field.move_caret(Unit::Char, true, shift);
                    ctx.actions.request_redraw = true;
                    return EventFlow::Handled;
                }
            }
            Key::Named(NamedKey::Home) => {
                if let Some(field) = self.active_field_mut() {
                    field.move_caret(Unit::Line, false, shift);
                    ctx.actions.request_redraw = true;
                    return EventFlow::Handled;
                }
            }
            Key::Named(NamedKey::End) => {
                if let Some(field) = self.active_field_mut() {
                    field.move_caret(Unit::Line, true, shift);
                    ctx.actions.request_redraw = true;
                    return EventFlow::Handled;
                }
            }
            _ => {}
        }

        if !ctrl
            && let Some(text) = event.text.as_deref()
            && !text.is_empty()
            && !text.chars().all(char::is_control)
            && let Some(field) = self.active_field_mut()
        {
            field.insert(text);
            ctx.actions.request_redraw = true;
            return EventFlow::Handled;
        }

        if self.bot_sync_modal.is_some() {
            EventFlow::Handled
        } else {
            EventFlow::PassToHost
        }
    }

    pub(crate) fn handle_wheel(&mut self, delta: MouseScrollDelta, ctx: &mut HostContext<'_>) {
        let dy = match delta {
            MouseScrollDelta::LineDelta(_, y) => y * 36.0,
            MouseScrollDelta::PixelDelta(pos) => (pos.y / self.scale_factor.max(1.0)) as f32,
        };
        let (x, y) = self.hover;
        if let Some(diff) = self.last_layout.diff
            && diff.contains(x, y)
        {
            if self.shows_bot_tools() {
                self.bot_panel_scroll =
                    (self.bot_panel_scroll - dy).clamp(0.0, self.bot_panel_max_scroll);
            } else {
                self.diff_scroll = (self.diff_scroll - dy).clamp(0.0, self.diff_max_scroll);
            }
        } else if self.last_layout.nav.contains(x, y) {
            self.nav_scroll = (self.nav_scroll - dy).clamp(0.0, self.nav_max_scroll);
        } else if self.last_layout.main.contains(x, y) {
            self.main_scroll = (self.main_scroll - dy).clamp(0.0, self.main_max_scroll);
        }
        ctx.actions.request_redraw = true;
    }
}
