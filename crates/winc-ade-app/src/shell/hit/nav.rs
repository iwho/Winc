//! 导航栏、项目、工作树、外部文件与新建会话的点击处理。

use crate::*;

impl WincAdeShell {
    pub(super) fn handle_nav_hit(&mut self, target: HitTarget, ctx: &mut HostContext<'_>) {
        match target {
            HitTarget::AddProject => {
                self.pending_folder = Some(FolderPurpose::Project);
                ctx.actions.pick_folder = true;
            }
            HitTarget::NewSession => {
                let Some(project_root) = self.selected_project.clone() else {
                    ctx.actions
                        .notices
                        .push("Please add a project first (+ Project)".to_owned());
                    return;
                };
                let worktree_path = self
                    .selected_worktree
                    .clone()
                    .unwrap_or_else(|| project_root.clone());
                self.view = MainView::Session;
                self.send_cmd(
                    RuntimeCommand::StartSession {
                        backend: self.backend,
                        project_root,
                        worktree_path,
                        title: None,
                    },
                    ctx,
                );
                self.focus = FocusTarget::Composer;
            }
            HitTarget::FocusSearch => {
                self.search_open = true;
                self.focus = FocusTarget::Search;
                ctx.actions.agent_action = Some(ShellAgentAction::Blur);
            }
            HitTarget::ToggleSearch => {
                if self.search_open && self.search.text().trim().is_empty() {
                    self.search_open = false;
                    if self.focus == FocusTarget::Search {
                        self.focus = FocusTarget::None;
                    }
                    self.ime_preedit = None;
                } else {
                    self.search_open = true;
                    self.focus = FocusTarget::Search;
                    ctx.actions.agent_action = Some(ShellAgentAction::Blur);
                }
            }
            HitTarget::ClearSearch => {
                self.search.set_text("");
                self.search_open = true;
                self.focus = FocusTarget::Search;
                ctx.actions.agent_action = Some(ShellAgentAction::Blur);
            }
            HitTarget::ToggleBotsSection => {
                self.bots_collapsed = !self.bots_collapsed;
                self.nav_tree_prefs.set_bots_collapsed(self.bots_collapsed);
                self.save_nav_tree_prefs(ctx);
            }
            HitTarget::AddBotSession(bot_id) => {
                self.start_bot_session(bot_id, None, ctx);
            }
            HitTarget::ToggleBot(bot_id) => {
                self.bot_menu = None;
                if let Some(bot) = self.bots.iter_mut().find(|b| b.id == bot_id) {
                    bot.collapsed = !bot.collapsed;
                    self.nav_tree_prefs.set_bot_collapsed(&bot_id, bot.collapsed);
                    self.save_nav_tree_prefs(ctx);
                }
            }
            HitTarget::OpenDispatchBot { bot_id, worktree } => {
                self.bot_menu = None;
                self.set_active_bot_id(Some(bot_id.clone()));
                let sessions = self.build_display_sessions(ctx.agent_sessions);
                let hit = resolve_dispatch_source_tab(
                    self.dispatch_source_tabs.get(&worktree),
                    &bot_id,
                    &sessions,
                )
                .map(|s| HitTarget::SelectAgentSession {
                    worktree: s.worktree.clone(),
                    backend_key: s.backend_key.to_owned(),
                    session_id: s.id.clone(),
                })
                .unwrap_or(HitTarget::OpenBot(bot_id));
                self.handle_hit(hit, ctx);
            }
            HitTarget::OpenBot(bot_id) => {
                self.bot_menu = None;
                self.pending_worktree_mount = false;
                if self.right_mode == RightPaneMode::ExternalEditor {
                    self.right_mode = RightPaneMode::Tools;
                    self.mode_before_external = None;
                    self.diff_open = true;
                    self.sync_layout_rects();
                }
                self.set_active_bot_id(Some(bot_id.clone()));
                let sessions = self.build_display_sessions(ctx.agent_sessions);
                // Keep old tabs available, but never reopen a previous binding by default.
                let current_dir = self
                    .bot_records
                    .iter()
                    .find(|rec| rec.id == bot_id)
                    .map(|rec| {
                        BotHomePaths::from_record(&self.active_bots_root(), rec).working_dir
                    });
                if let Some(s) = self.preferred_session_in_scope(
                    &SessionTabScope::Bot(bot_id.clone()),
                    sessions.iter().filter(|s| {
                        s.bot_id.as_ref() == Some(&bot_id)
                            && current_dir
                                .as_ref()
                                .is_none_or(|dir| draw::same_path(&s.worktree, dir))
                    }),
                ) {
                    self.handle_hit(
                        HitTarget::SelectAgentSession {
                            worktree: s.worktree.clone(),
                            backend_key: s.backend_key.to_owned(),
                            session_id: s.id.clone(),
                        },
                        ctx,
                    );
                    return;
                }
                // No live or saved Bot tab: use the explicit Bot creation path so
                // both pending identity and the first-turn context are retained.
                self.handle_hit(HitTarget::AddBotSession(bot_id), ctx);
            }
            HitTarget::ToggleProjectsSection => {
                self.projects_collapsed = !self.projects_collapsed;
                self.nav_tree_prefs
                    .set_projects_collapsed(self.projects_collapsed);
                self.save_nav_tree_prefs(ctx);
            }
            HitTarget::NewSessionInProject(root) => {
                self.selected_project = Some(root.clone());
                self.selected_worktree = Some(root.clone());
                self.view = MainView::Session;
                self.send_cmd(
                    RuntimeCommand::StartSession {
                        backend: self.backend,
                        project_root: root.clone(),
                        worktree_path: root,
                        title: None,
                    },
                    ctx,
                );
                self.focus = FocusTarget::Composer;
            }
            HitTarget::ToggleWorktreeClientPicker(repo, wt) => {
                self.client_picker_open = false;
                self.wt_menu_project = None;
                self.bot_menu = None;
                let target = (repo, wt);
                if self.wt_client_picker.as_ref() == Some(&target) {
                    self.wt_client_picker = None;
                } else {
                    self.wt_client_picker = Some(target);
                }
            }
            HitTarget::NewSessionInWorktreeWithBackend {
                repo,
                worktree,
                backend,
            } => {
                self.set_active_bot_id(None);
                self.wt_client_picker = None;
                self.client_picker_open = false;
                self.wt_menu_project = None;
                self.backend = backend;
                if self.selected_worktree.as_ref() != Some(&worktree) {
                    self.selected_diff_file = None;
                    self.diff_scroll = 0.0;
                }
                self.selected_project = Some(repo.clone());
                self.selected_worktree = Some(worktree.clone());
                self.ensure_visible_worktree(&repo, &worktree);
                self.save_visible_worktrees(&repo);
                self.save_ui_prefs();
                self.view = MainView::Session;
                self.focus = FocusTarget::None;
                self.exit_review_or_editor(ctx);
                ctx.actions.agent_action = Some(ShellAgentAction::NewSession {
                    bot_id: None,
                    restore: self.take_saved_tabs(&worktree, None),
                    path: worktree.clone(),
                    backend_key: backend.key().to_owned(),
                    system_prompt: None,
                });
                self.send_cmd(
                    RuntimeCommand::LoadDiffFiles {
                        root: worktree,
                        base_ref: None,
                    },
                    ctx,
                );
            }
            HitTarget::NewSessionWithBackend(backend) => {
                self.client_picker_open = false;
                self.wt_client_picker = None;
                self.backend = backend;
                let Some(project_root) = self.selected_project.clone() else {
                    ctx.actions
                        .notices
                        .push(t!("ade-nav-need-project-first").to_owned());
                    return;
                };
                let Some(worktree_path) = self.ordinary_worktree(&project_root) else {
                    ctx.actions
                        .notices
                        .push(t!("ade-nav-need-project-worktree").to_owned());
                    return;
                };
                self.set_active_bot_id(None);
                self.selected_worktree = Some(worktree_path.clone());
                self.ensure_visible_worktree(&project_root, &worktree_path);
                self.save_visible_worktrees(&project_root);
                self.view = MainView::Session;
                self.focus = FocusTarget::None;
                self.exit_review_or_editor(ctx);
                ctx.actions.agent_action = Some(ShellAgentAction::NewSession {
                    bot_id: None,
                    restore: self.take_saved_tabs(&worktree_path, None),
                    path: worktree_path,
                    backend_key: backend.key().to_owned(),
                    system_prompt: None,
                });
            }
            HitTarget::ToggleWorktreeMenu(repo) => {
                self.client_picker_open = false;
                self.wt_client_picker = None;
                if self.wt_menu_project.as_ref() == Some(&repo) {
                    self.wt_menu_project = None;
                } else {
                    self.wt_menu_project = Some(repo.clone());
                    self.send_cmd(RuntimeCommand::ListWorktrees { repo }, ctx);
                }
            }
            HitTarget::ToggleWorktreeVisibility(repo, wt) => {
                let list = self
                    .visible_worktrees
                    .entry(repo.clone())
                    .or_insert_with(|| vec![repo.clone()]);
                if let Some(pos) = list.iter().position(|p| draw::same_path(p, &wt)) {
                    list.remove(pos);
                } else {
                    list.push(wt);
                }
                self.save_visible_worktrees(&repo);
            }
            HitTarget::SetProjectBackend { repo, backend } => {
                self.send_cmd(RuntimeCommand::SetProjectBackend { repo, backend }, ctx);
                ctx.actions.request_redraw = true;
            }
            HitTarget::ToggleWorktreeSessions(wt_path) => {
                let expanded = if self
                    .expanded_worktrees
                    .iter()
                    .any(|p| draw::same_path(p, &wt_path))
                {
                    self.expanded_worktrees
                        .retain(|p| !draw::same_path(p, &wt_path));
                    false
                } else {
                    self.expanded_worktrees.insert(wt_path.clone());
                    true
                };
                self.nav_tree_prefs
                    .set_worktree_expanded(&wt_path, expanded);
                self.save_nav_tree_prefs(ctx);
            }
            HitTarget::ToggleWorktreeInput(repo) => {
                if self.wt_input_project.as_ref() == Some(&repo) {
                    self.wt_input_project = None;
                    self.focus = FocusTarget::None;
                } else {
                    self.collapsed_projects
                        .retain(|p| !draw::same_path(p, &repo));
                    self.selected_project = Some(repo.clone());
                    self.wt_input_project = Some(repo);
                    self.focus = FocusTarget::WorktreeBranch;
                    ctx.actions.agent_action = Some(ShellAgentAction::Blur);
                }
            }
            HitTarget::SelectExternalWorkspace => {
                if self.external_workspace.is_some() {
                    if self.right_mode != RightPaneMode::ExternalEditor {
                        self.mode_before_external = Some(self.right_mode);
                    }
                    self.right_mode = RightPaneMode::ExternalEditor;
                    self.view = MainView::Session;
                    self.focus = FocusTarget::None;
                    self.sync_layout_rects();
                    ctx.actions.agent_action = Some(ShellAgentAction::Blur);
                    ctx.actions.external_action = Some(ShellExternalAction::Activate);
                    ctx.actions.request_redraw = true;
                }
            }
            HitTarget::ToggleExternalWorkspace => {
                if let Some(ws) = self.external_workspace.as_mut() {
                    ws.collapsed = !ws.collapsed;
                    ctx.actions.request_redraw = true;
                }
            }
            HitTarget::OpenExternalFile(path) => {
                if self.right_mode != RightPaneMode::ExternalEditor {
                    self.mode_before_external = Some(self.right_mode);
                }
                let ws = self
                    .external_workspace
                    .get_or_insert_with(ExternalWorkspace::default);
                ws.add_files(std::slice::from_ref(&path));
                self.right_mode = RightPaneMode::ExternalEditor;
                self.view = MainView::Session;
                self.focus = FocusTarget::None;
                self.sync_layout_rects();
                ctx.actions.agent_action = Some(ShellAgentAction::Blur);
                ctx.actions.open_file = Some((path, ShellFileOpenSource::External));
                ctx.actions.request_redraw = true;
            }
            HitTarget::CloseExternalFile(path) => {
                ctx.actions.external_action = Some(ShellExternalAction::CloseFile(path));
                ctx.actions.request_redraw = true;
            }
            HitTarget::CloseExternalWorkspace => {
                ctx.actions.external_action = Some(ShellExternalAction::Leave { discard: true });
                ctx.actions.request_redraw = true;
            }
            HitTarget::SelectView(view) => {
                if view == MainView::Delivery {
                    self.auto_checked.clear();
                }
                let next = if view == MainView::Inbox && self.view == MainView::Inbox {
                    MainView::Session
                } else {
                    view
                };
                self.view = next;
                self.main_scroll = 0.0;
                if next != MainView::Session {
                    ctx.actions.agent_action = Some(ShellAgentAction::Hide);
                } else if let Some(wt) = self.selected_worktree.clone() {
                    self.exit_review_or_editor(ctx);
                    ctx.actions.agent_action = Some(self.open_or_restore_worktree(wt));
                }
            }
            HitTarget::ToggleProject(root) => {
                if self
                    .collapsed_projects
                    .iter()
                    .any(|p| draw::same_path(p, &root))
                {
                    self.collapsed_projects
                        .retain(|p| !draw::same_path(p, &root));
                    self.nav_tree_prefs.set_project_collapsed(&root, false);
                    self.save_nav_tree_prefs(ctx);
                    self.selected_project = Some(root.clone());
                    self.selected_worktree = Some(root.clone());
                    self.selected_diff_file = None;
                    self.pending_remove = None;
                    self.send_cmd(RuntimeCommand::ListWorktrees { repo: root.clone() }, ctx);
                    self.send_cmd(
                        RuntimeCommand::LoadDiffFiles {
                            root,
                            base_ref: None,
                        },
                        ctx,
                    );
                } else {
                    self.collapsed_projects.insert(root.clone());
                    self.nav_tree_prefs.set_project_collapsed(&root, true);
                    self.save_nav_tree_prefs(ctx);
                    if self
                        .wt_input_project
                        .as_ref()
                        .is_some_and(|p| draw::same_path(p, &root))
                    {
                        self.wt_input_project = None;
                    }
                }
            }
            HitTarget::RefreshWorktrees(repo) => {
                self.send_cmd(RuntimeCommand::ListWorktrees { repo }, ctx);
            }
            HitTarget::FocusWorktreeInput => {
                self.focus = FocusTarget::WorktreeBranch;
            }
            HitTarget::CreateWorktree(repo) => {
                let branch = self.wt_branch.text().trim().to_owned();
                if branch.is_empty() {
                    ctx.actions
                        .notices
                        .push("Enter a branch name before clicking +WT".to_owned());
                    self.focus = FocusTarget::WorktreeBranch;
                    return;
                }
                self.wt_branch.set_text("");
                self.wt_input_project = None;
                self.focus = FocusTarget::None;
                self.send_cmd(
                    RuntimeCommand::CreateWorktree {
                        repo,
                        branch,
                        base_ref: None,
                        create_branch: true,
                        root_override: None,
                        copy_ignored: Vec::new(),
                    },
                    ctx,
                );
            }
            HitTarget::SelectWorktree(repo, path) => {
                self.wt_menu_project = None;
                self.wt_client_picker = None;
                self.client_picker_open = false;
                self.pending_worktree_mount = false;
                self.set_active_bot_id(None);
                if matches!(
                    self.right_mode,
                    RightPaneMode::BotPanel | RightPaneMode::ExternalEditor
                ) {
                    self.right_mode = RightPaneMode::Tools;
                    self.mode_before_external = None;
                }
                self.selected_project = Some(repo.clone());
                self.selected_worktree = Some(path.clone());
                self.temp_wt_last_interaction
                    .insert(path.clone(), now_secs());
                self.selected_diff_file = None;
                self.diff_scroll = 0.0;
                self.ensure_visible_worktree(&repo, &path);
                self.save_visible_worktrees(&repo);
                self.save_ui_prefs();
                self.view = MainView::Session;
                self.focus = FocusTarget::None;
                self.exit_review_or_editor(ctx);
                let sessions = self.build_display_sessions(ctx.agent_sessions);
                if sessions
                    .iter()
                    .any(|s| s.worktree == path && s.bot_id.is_some())
                    && let Some(s) = self.preferred_session_in_scope(
                        &SessionTabScope::Worktree(path.clone()),
                        sessions
                            .iter()
                            .filter(|s| s.worktree == path && s.bot_id.is_none()),
                    )
                {
                    self.handle_hit(
                        HitTarget::SelectAgentSession {
                            worktree: path.clone(),
                            backend_key: s.backend_key.to_owned(),
                            session_id: s.id.clone(),
                        },
                        ctx,
                    );
                    return;
                }
                ctx.actions.agent_action = Some(self.open_or_restore_worktree(path.clone()));
                self.send_cmd(
                    RuntimeCommand::LoadDiffFiles {
                        root: path,
                        base_ref: None,
                    },
                    ctx,
                );
            }
            HitTarget::RequestRemoveWorktree(repo, path) => {
                self.pending_remove = Some(PendingWorktreeRemoval {
                    repo: repo.clone(),
                    path: path.clone(),
                    check: None,
                });
                self.send_cmd(RuntimeCommand::CheckWorktree { repo, path }, ctx);
            }
            HitTarget::ConfirmRemoveWorktree { repo, path, force } => {
                self.pending_remove = None;
                self.send_cmd(RuntimeCommand::RemoveWorktree { repo, path, force }, ctx);
            }
            HitTarget::CancelRemoveWorktree => {
                self.pending_remove = None;
            }
            _ => unreachable!("routed by shell::hit::handle_hit"),
        }
    }
}
