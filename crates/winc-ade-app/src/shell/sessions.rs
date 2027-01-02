//! 会话打开/切换/记忆、Bot Home 隔离、模式切换与页签同步。

use crate::*;

impl WincAdeShell {
    pub(crate) fn open_or_restore_worktree(&mut self, wt: PathBuf) -> ShellAgentAction {
        let tabs = self.take_saved_tabs(&wt, None);
        if !tabs.is_empty() {
            return ShellAgentAction::RestoreTabs {
                bot_id: None,
                path: wt,
                tabs,
            };
        }
        ShellAgentAction::OpenWorktree {
            path: wt,
            backend_key: None,
            system_prompt: None,
        }
    }

    /// Bot Home is never an ordinary project worktree, even if stale UI state selects it.
    pub(crate) fn is_bot_home(&self, path: &Path) -> bool {
        let root = self.active_bots_root();
        let canonical =
            |p: &Path| winc_config::files::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let root = canonical(&root);
        canonical(path)
            .ancestors()
            .any(|ancestor| draw::same_path(ancestor, &root))
    }

    pub(crate) fn ordinary_worktree(&self, project: &Path) -> Option<PathBuf> {
        if self.is_bot_home(project) {
            return None;
        }
        self.selected_worktree
            .as_ref()
            .filter(|path| {
                !self.is_bot_home(path)
                    && (path.as_path() == project
                        || self
                            .visible_worktrees
                            .get(project)
                            .is_some_and(|trees| trees.contains(path))
                        || self
                            .snapshot
                            .worktrees
                            .get(project)
                            .is_some_and(|trees| trees.iter().any(|tree| tree.path == **path)))
            })
            .cloned()
            .or_else(|| Some(project.to_path_buf()))
    }
    pub(crate) fn take_saved_tabs(&mut self, wt: &Path, bot_id: Option<&str>) -> Vec<ShellSavedTab> {
        let scope = (wt.to_path_buf(), bot_id.map(str::to_owned));
        if self.restored_scopes.insert(scope) {
            let mut tabs: Vec<ShellSavedTab> = self
                .saved_agent_tabs
                .iter()
                .filter(|t| t.worktree == wt && t.bot_id.as_deref() == bot_id)
                .map(|t| ShellSavedTab {
                    bot_id: t.bot_id.clone(),
                    backend_key: t.backend.key().to_owned(),
                    session_id: t.session_id.clone(),
                    title: t.title.clone(),
                    active: t.active,
                    order: t.order,
                })
                .collect();
            tabs.sort_by(|a, b| {
                a.order
                    .cmp(&b.order)
                    .then_with(|| a.session_id.cmp(&b.session_id))
            });
            return tabs;
        }
        Vec::new()
    }

    pub(crate) fn agent_tools_mode(&self) -> RightPaneMode {
        if self.active_bot_id.is_some() && self.bot_right_tab.is_none() {
            RightPaneMode::BotPanel
        } else {
            RightPaneMode::Tools
        }
    }

    pub(crate) fn shows_bot_tools(&self) -> bool {
        self.right_mode == RightPaneMode::BotPanel
            || (self.right_mode == RightPaneMode::FullscreenEditor
                && self.agent_tools_mode() == RightPaneMode::BotPanel)
    }

    pub(crate) fn enter_editor_mode(&mut self, ctx: &mut HostContext<'_>, mode: RightPaneMode) {
        if mode == RightPaneMode::Review && self.right_mode != RightPaneMode::Review {
            self.review_ratio = None;
        }
        if mode == RightPaneMode::ExternalEditor {
            if self.right_mode != RightPaneMode::ExternalEditor {
                self.mode_before_external = Some(self.right_mode);
            }
            self.diff_open = true;
        }
        self.right_mode = mode;
        self.sync_layout_rects();
        if matches!(
            mode,
            RightPaneMode::FullscreenEditor | RightPaneMode::ExternalEditor
        ) {
            ctx.actions.agent_action = Some(ShellAgentAction::Blur);
        }
        ctx.actions.request_redraw = true;
    }

    /// 退出审阅预览、全屏编辑器或外部文件临时项目纯编辑器模式，切回原工作区模式。
    pub(crate) fn exit_review_or_editor(&mut self, ctx: &mut HostContext<'_>) {
        if self.right_mode == RightPaneMode::ExternalEditor {
            let prev = self
                .mode_before_external
                .take()
                .unwrap_or(RightPaneMode::Tools);
            self.right_mode = if prev == RightPaneMode::ExternalEditor {
                RightPaneMode::Tools
            } else {
                prev
            };
            self.review_ratio = None;
            self.diff_open = true;
            self.sync_layout_rects();
            let discard = self.external_workspace.is_none();
            ctx.actions.external_action = Some(ShellExternalAction::Leave { discard });
            if std::mem::take(&mut self.pending_worktree_mount)
                && let Some(root) = self
                    .selected_worktree
                    .clone()
                    .or_else(|| self.selected_project.clone())
                && !self.is_bot_home(&root)
            {
                ctx.actions.agent_action = Some(self.open_or_restore_worktree(root.clone()));
                self.send_cmd(
                    RuntimeCommand::LoadDiffFiles {
                        root,
                        base_ref: None,
                    },
                    ctx,
                );
            }
            self.save_ui_prefs();
            ctx.actions.request_redraw = true;
            return;
        }
        if matches!(
            self.right_mode,
            RightPaneMode::Review | RightPaneMode::FullscreenEditor
        ) {
            self.right_mode = self.agent_tools_mode();
            self.review_ratio = None;
            self.sync_layout_rects();
            ctx.actions.request_redraw = true;
        }
    }

    pub(crate) fn remember_foreground_session(&mut self, live: &[ShellAgentSession]) {
        if let Some(session) = live.iter().find(|s| s.active) {
            self.remember_session_tab(
                session.bot_id.as_deref(),
                &session.worktree,
                session.backend_key,
                &session.id,
            );
        }
    }

    pub(crate) fn remember_session_tab(
        &mut self,
        bot_id: Option<&str>,
        worktree: &Path,
        backend_key: &str,
        session_id: &str,
    ) {
        if session_id.is_empty() || session_id.starts_with("__pending__:") {
            return;
        }
        self.recent_session_tabs.insert(
            match bot_id {
                Some(id) => SessionTabScope::Bot(id.to_owned()),
                None => SessionTabScope::Worktree(worktree.to_path_buf()),
            },
            SessionTabId {
                worktree: worktree.to_path_buf(),
                backend_key: backend_key.to_owned(),
                session_id: session_id.to_owned(),
            },
        );
    }

    pub(crate) fn preferred_session_in_scope<'a>(
        &self,
        scope: &SessionTabScope,
        mut candidates: impl Iterator<Item = &'a ShellAgentSession> + Clone,
    ) -> Option<&'a ShellAgentSession> {
        let preferred = pick_preferred_session(candidates.clone())?;
        if preferred.active {
            return Some(preferred);
        }
        self.recent_session_tabs
            .get(scope)
            .and_then(|tab| candidates.find(|s| tab.matches(&s.worktree, s.backend_key, &s.id)))
            .or(Some(preferred))
    }

    pub(crate) fn sync_agent_tabs(&mut self, live: &[ShellAgentSession]) {
        self.remember_foreground_session(live);
        let next = compute_next_saved_tabs(
            live,
            &self.saved_agent_tabs,
            &mut self.seen_live_scopes,
            &mut self.restored_scopes,
        );
        if next != self.saved_agent_tabs {
            self.saved_agent_tabs = next;
            self.save_agent_tabs_if_dirty();
        }
    }


    pub(crate) fn build_display_sessions(&self, live: &[ShellAgentSession]) -> Vec<ShellAgentSession> {
        merge_display_sessions(live, &self.saved_agent_tabs, &self.seen_live_scopes)
    }


    pub(crate) fn start_bot_session(
        &mut self,
        bot_id: String,
        backend_override: Option<String>,
        ctx: &mut HostContext<'_>,
    ) {
        self.bot_menu = None;
        self.set_active_bot_id(Some(bot_id.clone()));
        let Some(rec) = self.bot_records.iter().find(|b| b.id == bot_id) else {
            return;
        };
        let paths = ensure_bot_workspace(&self.active_bots_root(), rec);
        let system_prompt = build_bot_context_with_workspaces(
            &paths,
            &rec.system_prompt,
            None,
            rec.memory_enabled,
            Some(&self.snapshot),
        );
        let backend_key = backend_override.unwrap_or_else(|| rec.backend.key().to_owned());
        if let Some(bot) = self.bots.iter_mut().find(|b| b.id == bot_id) {
            bot.collapsed = false;
        }
        self.bots_collapsed = false;
        self.view = MainView::Session;
        self.focus = FocusTarget::None;
        self.exit_review_or_editor(ctx);
        let path = paths.working_dir;
        self.selected_worktree = Some(path.clone());
        let restore = self.take_saved_tabs(&path, Some(&bot_id));
        ctx.actions.agent_action = Some(ShellAgentAction::NewSession {
            bot_id: Some(bot_id),
            restore,
            path: path.clone(),
            backend_key,
            system_prompt,
        });
        self.send_cmd(
            RuntimeCommand::LoadDiffFiles {
                root: path,
                base_ref: None,
            },
            ctx,
        );
    }

    pub(crate) fn set_active_bot_id(&mut self, bot_id: Option<String>) {
        if self.active_bot_id != bot_id {
            let was_bot = self.active_bot_id.is_some();
            let is_bot = bot_id.is_some();
            self.active_bot_id = bot_id;
            self.home_tree = Default::default();
            self.bot_panel_tab = BotPanelTab::Overview;
            self.bot_panel_focus = None;
            self.bot_panel_scroll = 0.0;
            self.bot_item_inline_action = None;
            self.bot_file_preview = None;
            self.bot_home_files_cached_for = None;
            if was_bot != is_bot {
                if is_bot {
                    match self.bot_right_tab {
                        None => {
                            if matches!(
                                self.right_mode,
                                RightPaneMode::Tools | RightPaneMode::BotPanel
                            ) {
                                self.right_mode = RightPaneMode::BotPanel;
                            }
                            self.pending_right_tab_sync = None;
                        }
                        Some(view) => {
                            if self.right_mode == RightPaneMode::BotPanel {
                                self.right_mode = RightPaneMode::Tools;
                            }
                            self.pending_right_tab_sync = Some(view);
                        }
                    }
                } else {
                    if self.right_mode == RightPaneMode::BotPanel {
                        self.right_mode = RightPaneMode::Tools;
                    }
                    self.pending_right_tab_sync =
                        (!self.worktree_agent_tab).then_some(self.worktree_right_tab);
                }
            }
        }
    }

    pub(crate) fn follow_bot_session(&mut self, sessions: &[ShellAgentSession]) {
        let active = sessions.iter().find(|s| s.active);
        let key = active.map(|s| (s.worktree.clone(), s.backend_key.to_owned(), s.id.clone()));
        if self.followed_bot_session != key {
            self.followed_bot_session = key;
            if let Some(session) = active {
                self.set_active_bot_id(session.bot_id.clone());
            }
        }
    }

    pub(crate) fn ensure_active_bot_id(&mut self) {
        if self.active_bot_id.is_some()
            && validate_active_bot_id(self.active_bot_id.as_deref(), &self.bot_records).is_none()
        {
            self.set_active_bot_id(None);
        }
    }

    pub(crate) fn refresh_bot_home_files_cache(&mut self) {
        self.ensure_active_bot_id();
        if let Some(id) = self.active_bot_id.clone()
            && let Some(rec) = self.bot_records.iter().find(|b| b.id == id)
        {
            let root = self.active_bots_root();
            let paths = BotHomePaths::from_record(&root, rec);
            self.bot_home_files_cache = self.home_tree.list(&paths.home_dir);
            self.bot_home_files_cached_for = Some(id);
        } else {
            self.bot_home_files_cache.clear();
            self.bot_home_files_cached_for = None;
        }
    }

}
