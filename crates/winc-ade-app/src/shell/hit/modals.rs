//! 模态框、Bot 同步设置、上下文菜单、浮层与状态栏开关的点击处理。

use crate::*;

impl WincAdeShell {
    pub(super) fn handle_modal_hit(&mut self, target: HitTarget, ctx: &mut HostContext<'_>) {
        match target {
            HitTarget::PickBotsRoot => {
                let mut url = TextField::default();
                url.set_text(self.bots_repo_url.as_deref().unwrap_or(""));
                self.bot_sync_modal = Some(BotSyncModalDraft {
                    panel: Panel {
                        policy: self.maintenance.clone(),
                        ..Default::default()
                    },
                    url,
                    root: self.bots_root.clone(),
                    auto_sync: self.bots_auto_sync,
                    error: None,
                });
                self.focus = FocusTarget::BotSyncUrl;
                self.ime_preedit = None;
                ctx.actions.agent_action = Some(ShellAgentAction::Blur);
            }
            HitTarget::BotSyncUrlInput => self.focus = FocusTarget::BotSyncUrl,
            HitTarget::BotSyncPickFolder => {
                self.pending_folder = Some(FolderPurpose::BotsRoot);
                ctx.actions.pick_folder = true;
            }
            HitTarget::BotSyncUseDefaultFolder => {
                if let Some(m) = self.bot_sync_modal.as_mut() {
                    m.root = None;
                }
            }
            HitTarget::Maintenance(i) => {
                use winc_ade_runtime::maintenance as m;
                let root = self.active_bots_root();
                if let Some(d) = self.bot_sync_modal.as_mut() {
                    let a = &mut d.panel;
                    let p = &mut a.policy;
                    if i != 12 {
                        a.preview = None;
                        a.note.clear()
                    }
                    match i {
                        99 => a.open = !a.open,
                        0 => p.mode = (p.mode + 1) % 3,
                        1 => p.day = (p.day + 1) % 7,
                        2 => p.hour = (p.hour + 1) % 24,
                        3 => p.minute = (p.minute + 1) % 60,
                        4 => p.capacity = !p.capacity,
                        5 => a.index = (a.index + 1) % self.bot_records.len().max(1),
                        6 => {
                            if let Some(b) = self.bot_records.get(a.index) {
                                if p.excluded.contains(&b.id) {
                                    p.excluded.retain(|id| id != &b.id)
                                } else {
                                    p.excluded.push(b.id.clone())
                                }
                            }
                        }
                        7 => p.clean = !p.clean,
                        8..=10 => {
                            let v = &mut p.days[i - 8];
                            *v = *v % 30 + 1
                        }
                        11 | 12 if d.root != self.bots_root || self.bot_sync_in_flight => {
                            a.note = t!("ade-maint-save-dir-first").to_owned()
                        }
                        11 => {
                            self.maintenance = p.clone();
                            let ids: Vec<_> = self
                                .bot_records
                                .iter()
                                .filter(|b| b.memory_enabled && !p.excluded.contains(&b.id))
                                .map(|b| b.id.clone())
                                .collect();
                            a.note = t!("ade-maint-queued-note", count = ids.len());
                            self.save_ui_prefs();
                            for bot_id in ids {
                                self.send_cmd(
                                    RuntimeCommand::RunScheduleNow {
                                        bot_id,
                                        schedule_id: "@memory".into(),
                                    },
                                    ctx,
                                )
                            }
                        }
                        12 => {
                            let mut list = vec![];
                            let mut count = 0;
                            let mut bytes = 0;
                            let approved = a.preview.take();
                            for b in self
                                .bot_records
                                .iter()
                                .filter(|b| b.memory_enabled && !p.excluded.contains(&b.id))
                            {
                                let paths = BotHomePaths::from_record(&root, b);
                                if self.snapshot.schedule_history.iter().any(|r|r.bot_id==b.id&&r.status==winc_ade_runtime::schedule::ScheduleRunStatus::Running)||self.snapshot.sessions.iter().any(|s| {
                                    (draw::same_path(&s.worktree_path,&paths.working_dir)||b.sessions.iter().any(|session|session.id==s.id))
                                        && matches!(
                                            s.status,
                                            winc_ade_runtime::SessionStatus::Starting
                                                | winc_ade_runtime::SessionStatus::Running
                                                | winc_ade_runtime::SessionStatus::WaitingInput
                                        )
                                }) || self.snapshot.dispatches.iter().any(|t| {
                                    t.from_bot.as_ref() == Some(&b.id)
                                        && matches!(
                                            t.status,
                                            DispatchStatus::Running | DispatchStatus::Queued
                                        )
                                }) {
                                    continue;
                                }
                                if let Some(old) = &approved {
                                    if let Some((_, files)) = old.iter().find(|(id, _)| id == &b.id)
                                    {
                                        count += m::clean(
                                            &paths.home_dir,
                                            &b.id,
                                            p,
                                            &self.snapshot.dispatches,
                                            files,
                                        )
                                    }
                                } else {
                                    let files = m::preview(
                                        &paths.home_dir,
                                        &b.id,
                                        p,
                                        &self.snapshot.dispatches,
                                    );
                                    count += files.len();
                                    bytes += files.iter().map(|c| c.2).sum::<u64>();
                                    list.push((b.id.clone(), files))
                                }
                            }
                            if approved.is_none() {
                                a.preview = Some(list);
                                a.note = t!(
                                    "ade-maint-clean-preview",
                                    count = count,
                                    bytes = bytes,
                                )
                            } else {
                                a.note = t!("ade-maint-clean-done", count = count)
                            }
                        }
                        _ => {}
                    }
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::BotSyncToggleAuto => {
                if let Some(m) = self.bot_sync_modal.as_mut() {
                    m.auto_sync = !m.auto_sync;
                }
            }
            HitTarget::BotSyncSave => self.save_bot_sync_modal(),
            HitTarget::BotSyncCancel => {
                self.bot_sync_modal = None;
                self.pending_folder = None;
                self.focus = FocusTarget::None;
                self.ime_preedit = None;
            }
            HitTarget::RefreshBotsFromRoot => {
                // Manual sync works even with auto sync off; auto_push still follows bots_auto_sync.
                if self.bots_repo_url.is_some() {
                    self.start_bot_sync();
                } else if !self.bot_sync_in_flight {
                    self.scan_local_bots_root();
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::AddBot => {
                self.bot_menu = None;
                let default_color = next_free_bot_color(&self.bot_records);
                self.bot_modal = Some(BotModalDraft {
                    editing_bot_id: None,
                    name: TextField::default(),
                    avatar: Some("bot".to_owned()),
                    color: Some(default_color),
                    backend: self.backend,
                    prompt: TextField::default(),
                    workspace_dir: None,
                    memory_enabled: true,
                });
                self.pending_folder = None;
                self.focus = FocusTarget::BotName;
                ctx.actions.agent_action = Some(ShellAgentAction::Blur);
            }
            HitTarget::EditBot(bot_id) => {
                self.bot_menu = None;
                if let Some(rec) = self.bot_records.iter().find(|b| b.id == bot_id) {
                    let mut name = TextField::default();
                    name.set_text(&rec.name);
                    let mut prompt = TextField::default();
                    prompt.set_text(&rec.system_prompt);
                    let resolved_color = rec.color.or_else(|| {
                        Some(draw::badge_slot_hash(&rec.name, draw::BADGE_COLOR_COUNT) as u8)
                    });
                    self.bot_modal = Some(BotModalDraft {
                        editing_bot_id: Some(rec.id.clone()),
                        name,
                        avatar: rec.avatar.clone(),
                        color: resolved_color,
                        backend: rec.backend,
                        prompt,
                        workspace_dir: rec.workspace_dir.clone(),
                        memory_enabled: rec.memory_enabled,
                    });
                    self.pending_folder = None;
                    self.focus = FocusTarget::BotName;
                    ctx.actions.agent_action = Some(ShellAgentAction::Blur);
                }
            }
            HitTarget::PickBotAvatar(avatar) => {
                if let Some(modal) = self.bot_modal.as_mut() {
                    modal.avatar = avatar;
                }
            }
            HitTarget::PickBotColor(color) => {
                if let Some(modal) = self.bot_modal.as_mut() {
                    modal.color = color;
                }
            }
            HitTarget::ToggleBotMemory => {
                if let Some(modal) = self.bot_modal.as_mut() {
                    modal.memory_enabled = !modal.memory_enabled;
                }
            }
            HitTarget::CloseBotMenu => {
                self.bot_menu = None;
            }
            HitTarget::CloseBotModal => {
                self.bot_modal = None;
                self.pending_folder = None;
                if matches!(self.focus, FocusTarget::BotName | FocusTarget::BotPrompt) {
                    self.focus = FocusTarget::None;
                }
            }
            HitTarget::FocusBotName => {
                self.focus = FocusTarget::BotName;
            }
            HitTarget::FocusBotPrompt => {
                self.focus = FocusTarget::BotPrompt;
            }
            HitTarget::PickBotBackend(backend) => {
                if let Some(modal) = self.bot_modal.as_mut() {
                    modal.backend = backend;
                }
            }
            HitTarget::ClearBotFolder => {
                if let Some(modal) = self.bot_modal.as_mut() {
                    modal.workspace_dir = None;
                }
            }
            HitTarget::PickBotFolder => {
                self.pending_folder = Some(FolderPurpose::BotWorkspace);
                ctx.actions.pick_folder = true;
            }
            HitTarget::ConfirmCreateBot => {
                self.confirm_create_bot(ctx);
            }
            HitTarget::DeleteBot(bot_id) => {
                self.bot_menu = None;
                self.bot_records.retain(|b| b.id != bot_id);
                self.bots.retain(|b| b.id != bot_id);
                if self.nav_tree_prefs.remove_bot(&bot_id) {
                    self.save_nav_tree_prefs(ctx);
                }
                if self.active_bot_id.as_deref() == Some(bot_id.as_str()) {
                    self.set_active_bot_id(None);
                }
                let _ = self
                    .runtime
                    .send(RuntimeCommand::SaveBots(self.bot_records.clone()));
                self.request_schedule_reload();
            }
            HitTarget::ToggleClientPicker => {
                self.client_picker_open = !self.client_picker_open;
                self.wt_client_picker = None;
                self.wt_menu_project = None;
            }
            HitTarget::ClosePopovers => {
                self.client_picker_open = false;
                self.wt_client_picker = None;
                self.wt_menu_project = None;
            }
            HitTarget::ToggleIpc => {
                if self.external_daemon {
                    ctx.actions
                        .notices
                        .push(t!("ade-ipc-external-daemon").to_owned());
                } else {
                    self.ipc_enabled = !self.ipc_enabled;
                    if self.ipc_enabled {
                        self.start_embedded_ipc();
                        if self.embedded_ipc.is_some() {
                            ctx.actions
                                .notices
                                .push(t!("ade-ipc-embedded-started").to_owned());
                        } else {
                            ctx.actions
                                .notices
                                .push(t!("ade-ipc-embedded-failed").to_owned());
                        }
                    } else {
                        self.embedded_ipc = None;
                        ctx.actions
                            .notices
                            .push(t!("ade-ipc-embedded-stopped").to_owned());
                    }
                    self.save_ui_prefs();
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::ToggleTerminal => {
                if self.diff_open && self.right_mode == RightPaneMode::Terminal {
                    self.diff_open = false;
                    self.right_mode = RightPaneMode::Tools;
                } else {
                    self.diff_open = true;
                    self.right_mode = RightPaneMode::Terminal;
                    self.focus = FocusTarget::None;
                    self.bot_panel_focus = None;
                    self.last_ime_cursor = None;
                    ctx.actions.open_terminal = Some(winc_app::shell::ShellTerminalRequest {
                        cwd: self
                            .selected_worktree
                            .clone()
                            .or_else(|| self.selected_project.clone()),
                    });
                }
                self.sync_layout_rects();
                self.save_ui_prefs();
                ctx.actions.request_redraw = true;
            }
            HitTarget::ToggleDiff => {
                if self.diff_open {
                    self.diff_open = false;
                    self.right_mode = RightPaneMode::Tools;
                } else {
                    self.diff_open = true;
                    self.right_mode = RightPaneMode::Tools;
                }
                self.save_ui_prefs();
                if self.diff_open
                    && let Some(root) = self
                        .selected_worktree
                        .clone()
                        .or_else(|| self.selected_project.clone())
                {
                    self.send_cmd(
                        RuntimeCommand::LoadDiffFiles {
                            root,
                            base_ref: None,
                        },
                        ctx,
                    );
                }
            }
            HitTarget::ToggleEditorMode => {
                self.focus = FocusTarget::None;
                self.ime_preedit = None;
                if matches!(
                    self.right_mode,
                    RightPaneMode::Review
                        | RightPaneMode::FullscreenEditor
                        | RightPaneMode::ExternalEditor
                ) {
                    self.exit_review_or_editor(ctx);
                } else {
                    self.enter_editor_mode(ctx, RightPaneMode::FullscreenEditor);
                }
            }
            HitTarget::OpenSettings => {
                ctx.actions.open_settings = true;
            }
            HitTarget::ToggleProxyMenu => {
                self.client_picker_open = false;
                self.wt_client_picker = None;
                self.wt_menu_project = None;
                self.bot_menu = None;
                self.quota_popover_open = false;
                ctx.actions.toggle_proxy_menu = self.last_proxy_status_rect;
            }
            HitTarget::ToggleEditorLock => {
                ctx.actions.toggle_editor_lock = true;
            }
            HitTarget::ToggleGitBranchPicker => {
                self.client_picker_open = false;
                self.wt_client_picker = None;
                self.wt_menu_project = None;
                self.bot_menu = None;
                ctx.actions.toggle_git_branch_picker = self.last_git_branch_rect;
            }
            HitTarget::ToggleGitPanel => {
                self.client_picker_open = false;
                self.wt_client_picker = None;
                self.wt_menu_project = None;
                self.bot_menu = None;
                self.quota_popover_open = false;
                ctx.actions.toggle_git_panel = true;
            }
            HitTarget::ToggleQuotaPopover => {
                self.client_picker_open = false;
                self.wt_client_picker = None;
                self.wt_menu_project = None;
                self.bot_menu = None;
                self.quota_popover_open = !self.quota_popover_open;
                if self.quota_popover_open {
                    self.maybe_spawn_agy_quota_probe(ctx.agent_sessions, false);
                    self.maybe_spawn_codex_quota_probe(ctx.agent_quotas, false);
                }
            }
            HitTarget::CloseQuotaPopover => {
                self.quota_popover_open = false;
            }
            HitTarget::RefreshAgentQuotas => {
                self.maybe_spawn_agy_quota_probe(ctx.agent_sessions, true);
                self.maybe_spawn_codex_quota_probe(ctx.agent_quotas, true);
            }
            HitTarget::ConsumeOverlay => {}
            _ => unreachable!("routed by shell::hit::handle_hit"),
        }
    }
}
