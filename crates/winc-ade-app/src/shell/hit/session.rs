//! 会话选择、输入框、审批、收件箱与 Diff 的点击处理。

use crate::*;

impl WincAdeShell {
    pub(super) fn handle_session_hit(&mut self, target: HitTarget, ctx: &mut HostContext<'_>) {
        match target {
            HitTarget::SelectSession(session_id) => {
                self.wt_client_picker = None;
                self.client_picker_open = false;
                let mut open_wt = None;
                if let Some(s) = self.snapshot.sessions.iter().find(|s| s.id == session_id) {
                    if self.is_bot_home(&s.worktree_path) {
                        ctx.actions
                            .notices
                            .push(t!("ade-nav-open-bot-home-only-from-bot").to_owned());
                        return;
                    }
                    self.selected_project = Some(s.project_root.clone());
                    self.selected_worktree = Some(s.worktree_path.clone());
                    open_wt = Some((s.worktree_path.clone(), s.backend.key().to_owned()));
                }
                self.view = MainView::Session;
                self.main_scroll = 0.0;
                self.focus = FocusTarget::None;
                if let Some((path, key)) = open_wt {
                    ctx.actions.agent_action = Some(ShellAgentAction::OpenWorktree {
                        path,
                        backend_key: Some(key),
                        system_prompt: None,
                    });
                }
                self.send_cmd(RuntimeCommand::ResumeSession { session_id }, ctx);
            }
            HitTarget::CloseSession(session_id) => {
                // 若正在关闭当前激活会话，先切换焦点，并通知运行时移除并持久化保存。
                self.send_cmd(RuntimeCommand::CloseSession { session_id }, ctx);
            }
            HitTarget::SelectAgentSession {
                worktree,
                backend_key,
                session_id,
            } => {
                self.wt_client_picker = None;
                self.client_picker_open = false;
                self.pending_worktree_mount = false;
                if self.right_mode == RightPaneMode::ExternalEditor {
                    self.right_mode = RightPaneMode::Tools;
                    self.mode_before_external = None;
                    self.diff_open = true;
                    self.sync_layout_rects();
                }
                let live_tab = ctx.agent_sessions.iter().find(|s| {
                    s.worktree == worktree && s.backend_key == backend_key && s.id == session_id
                });
                let tab_bot = live_tab.map(|s| s.bot_id.clone()).or_else(|| {
                    self.saved_agent_tabs
                        .iter()
                        .find(|s| {
                            s.worktree == worktree
                                && s.backend.key() == backend_key
                                && s.session_id == session_id
                        })
                        .map(|s| s.bot_id.clone())
                });
                let bot_id = tab_bot.flatten();
                if bot_id.is_none() && self.is_bot_home(&worktree) {
                    ctx.actions
                        .notices
                        .push(t!("ade-nav-legacy-bot-session").to_owned());
                    return;
                }
                self.remember_session_tab(
                    bot_id.as_deref(),
                    &worktree,
                    &backend_key,
                    &session_id,
                );
                self.set_active_bot_id(bot_id.clone());
                self.selected_worktree = Some(worktree.clone());
                self.temp_wt_last_interaction
                    .insert(worktree.clone(), now_secs());
                self.view = MainView::Session;
                self.focus = FocusTarget::None;
                self.exit_review_or_editor(ctx);
                let scope = (worktree.clone(), bot_id.clone());
                if live_tab.is_none() && !self.restored_scopes.contains(&scope) {
                    for tab in &mut self.saved_agent_tabs {
                        if tab.worktree == worktree && tab.bot_id == bot_id {
                            tab.active =
                                tab.session_id == session_id && tab.backend.key() == backend_key;
                        }
                    }
                    self.save_agent_tabs_if_dirty();
                    let tabs = self.take_saved_tabs(&worktree, bot_id.as_deref());
                    ctx.actions.agent_action = Some(ShellAgentAction::RestoreTabs {
                        bot_id,
                        path: worktree.clone(),
                        tabs,
                    });
                } else {
                    ctx.actions.agent_action = Some(ShellAgentAction::OpenSession {
                        bot_id,
                        path: worktree.clone(),
                        backend_key,
                        session_id,
                    });
                }
                self.send_cmd(
                    RuntimeCommand::LoadDiffFiles {
                        root: worktree,
                        base_ref: None,
                    },
                    ctx,
                );
            }
            HitTarget::CloseAgentSession {
                worktree,
                backend_key,
                session_id,
            } => {
                let bot_id = ctx
                    .agent_sessions
                    .iter()
                    .find(|s| {
                        s.worktree == worktree
                            && s.backend_key == backend_key
                            && s.id == session_id
                    })
                    .and_then(|s| s.bot_id.clone())
                    .or_else(|| {
                        self.saved_agent_tabs
                            .iter()
                            .find(|s| {
                                s.worktree == worktree
                                    && s.backend.key() == backend_key
                                    && s.session_id == session_id
                            })
                            .and_then(|s| s.bot_id.clone())
                    });
                self.recent_session_tabs
                    .retain(|_, tab| !tab.matches(&worktree, &backend_key, &session_id));
                let prev_len = self.saved_agent_tabs.len();
                self.saved_agent_tabs.retain(|t| {
                    !(t.worktree == worktree
                        && t.backend.key() == backend_key
                        && t.session_id == session_id)
                });
                if self.saved_agent_tabs.len() != prev_len {
                    self.save_agent_tabs_if_dirty();
                }
                ctx.actions.agent_action = Some(ShellAgentAction::CloseSession {
                    bot_id,
                    path: worktree,
                    backend_key,
                    session_id,
                });
            }
            HitTarget::Composer => {
                self.focus = FocusTarget::Composer;
            }
            HitTarget::SendPrompt => {
                self.submit_composer(ctx);
            }
            HitTarget::StopTurn => {
                if let Some(session_id) = self.snapshot.active_session.clone() {
                    self.send_cmd(RuntimeCommand::StopTurn { session_id }, ctx);
                }
            }
            HitTarget::RespondApproval {
                approval_id,
                decision,
            } => {
                self.send_cmd(
                    RuntimeCommand::RespondApproval {
                        approval_id,
                        decision,
                    },
                    ctx,
                );
            }
            HitTarget::AcceptElicitation(elicitation_id) => {
                self.send_cmd(
                    RuntimeCommand::RespondElicitation {
                        elicitation_id,
                        response: ElicitationResponse::Accept(Vec::new()),
                    },
                    ctx,
                );
            }
            HitTarget::DeclineElicitation(elicitation_id) => {
                self.send_cmd(
                    RuntimeCommand::RespondElicitation {
                        elicitation_id,
                        response: ElicitationResponse::Decline,
                    },
                    ctx,
                );
            }
            HitTarget::ToggleInboxFilter => {
                self.inbox_unread_only = !self.inbox_unread_only;
                self.main_scroll = 0.0;
            }
            HitTarget::InboxJumpSession { id, session_id } => {
                self.view = MainView::Session;
                self.main_scroll = 0.0;
                if self
                    .snapshot
                    .inbox
                    .iter()
                    .any(|item| item.id == id && item.state == winc_ade_runtime::InboxState::Unread)
                {
                    self.send_cmd(RuntimeCommand::MarkInboxRead { id }, ctx);
                }
                self.send_cmd(
                    RuntimeCommand::SelectSession {
                        session_id: Some(session_id),
                    },
                    ctx,
                );
            }
            HitTarget::InboxMarkRead(id) => {
                self.send_cmd(RuntimeCommand::MarkInboxRead { id }, ctx);
            }
            HitTarget::InboxMarkAllRead => {
                for id in collect_unread_inbox_ids(&self.snapshot.inbox) {
                    self.send_cmd(RuntimeCommand::MarkInboxRead { id }, ctx);
                }
            }
            HitTarget::InboxArchive(id) => {
                self.send_cmd(RuntimeCommand::ArchiveInboxItem { id }, ctx);
            }
            HitTarget::RefreshDiff => {
                if let Some(root) = self
                    .selected_worktree
                    .clone()
                    .or_else(|| self.selected_project.clone())
                {
                    self.send_cmd(
                        RuntimeCommand::LoadDiffFiles {
                            base_ref: self
                                .snapshot
                                .diff_report
                                .as_ref()
                                .filter(|r| r.root == root)
                                .map(|r| r.base_ref.clone()),
                            root,
                        },
                        ctx,
                    );
                }
            }
            HitTarget::SelectDiffFile(path) => {
                self.selected_diff_file = Some(path.clone());
                self.diff_scroll = 0.0;
                if let Some(root) = self
                    .selected_worktree
                    .clone()
                    .or_else(|| self.selected_project.clone())
                {
                    self.send_cmd(
                        RuntimeCommand::LoadFileDiff {
                            base_ref: self
                                .snapshot
                                .diff_report
                                .as_ref()
                                .filter(|r| r.root == root)
                                .map(|r| r.base_ref.clone()),
                            root,
                            path,
                        },
                        ctx,
                    );
                }
            }
            _ => unreachable!("routed by shell::hit::handle_hit"),
        }
    }
}
