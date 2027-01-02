//! `ShellHost` trait 实现（宿主回调、窗口事件与帧绘制）。

use crate::*;

// Keep tab selection independent of the window/runtime so all transitions share
// the same open/redraw contract.
pub(crate) fn select_right_tab(
    mode: &mut RightPaneMode,
    open: &mut bool,
    view: Option<winc_app::shell::ShellToolsView>,
    actions: &mut winc_app::shell::HostActions,
) {
    if *mode != RightPaneMode::FullscreenEditor {
        *mode = if view.is_some() {
            RightPaneMode::Tools
        } else {
            RightPaneMode::BotPanel
        };
    }
    *open = true;
    actions.switch_tools_view = view;
    actions.request_redraw = true;
}


impl ShellHost for WincAdeShell {
    fn on_terminal_toggled(&mut self, ctx: &mut HostContext<'_>) {
        self.handle_hit(HitTarget::ToggleTerminal, ctx);
    }

    fn on_new_bot_session(
        &mut self,
        ctx: &mut HostContext<'_>,
        bot_id: String,
        backend_key: String,
    ) {
        self.start_bot_session(bot_id, Some(backend_key), ctx);
    }

    fn on_tools_tab_clicked(
        &mut self,
        ctx: &mut HostContext<'_>,
        view: winc_app::shell::ShellToolsView,
    ) {
        if self.active_bot_id.is_some() {
            self.bot_right_tab = Some(view);
        } else {
            self.worktree_right_tab = view;
            self.worktree_agent_tab = false;
        }
        self.pending_right_tab_sync = None;
        select_right_tab(
            &mut self.right_mode,
            &mut self.diff_open,
            Some(view),
            ctx.actions,
        );
        self.sync_layout_rects();
        self.save_ui_prefs();
    }

    fn on_tools_collapsed(&mut self, ctx: &mut HostContext<'_>) {
        self.diff_open = false;
        self.sync_layout_rects();
        self.save_ui_prefs();
        ctx.actions.request_redraw = true;
    }

    fn on_bot_tab_clicked(&mut self, ctx: &mut HostContext<'_>) {
        self.pending_right_tab_sync = None;
        self.ensure_active_bot_id();
        if self.active_bot_id.is_some() {
            self.bot_right_tab = None;
            self.bot_panel_tab = BotPanelTab::Overview;
            self.bot_panel_focus = None;
            self.bot_panel_scroll = 0.0;
            select_right_tab(&mut self.right_mode, &mut self.diff_open, None, ctx.actions);
            if self.bot_panel_tab == BotPanelTab::Files && self.bot_file_preview.is_none() {
                self.refresh_bot_home_files_cache();
            }
        } else {
            self.worktree_agent_tab = true;
            if self.right_mode != RightPaneMode::FullscreenEditor {
                self.right_mode = RightPaneMode::Tools;
            }
            self.diff_open = true;
            ctx.actions.request_redraw = true;
        }
        self.sync_layout_rects();
        self.save_ui_prefs();
    }

    fn on_resumed(&mut self, ctx: &mut HostContext<'_>) {
        self.maybe_auto_sync_bots();
        self.scale_factor = ctx.scale_factor;
        self.last_frame_bg = ctx.palette.frame_bg;
        let (_redraw, notices) = self.pump_runtime(ctx);
        ctx.actions.notices.extend(notices);
        let repos: Vec<PathBuf> = self
            .snapshot
            .projects
            .iter()
            .map(|p| p.root.clone())
            .collect();
        for repo in repos {
            self.send_cmd(RuntimeCommand::ListWorktrees { repo }, ctx);
        }
        if self.right_mode == RightPaneMode::ExternalEditor {
            // 直接以外部文件启动时跳过默认工作树自动挂载与 Agent 进程启动，
            // 仅在用户退出纯编辑器模式后补挂载。
            self.pending_worktree_mount = true;
            ctx.actions.request_redraw = true;
            return;
        }
        if let Some(root) = self
            .selected_worktree
            .clone()
            .or_else(|| self.selected_project.clone())
        {
            if self.is_bot_home(&root) {
                if let Some(bot_id) = self
                    .bot_records
                    .iter()
                    .find(|rec| {
                        BotHomePaths::from_record(&self.active_bots_root(), rec).working_dir == root
                    })
                    .map(|rec| rec.id.clone())
                {
                    self.handle_hit(HitTarget::OpenBot(bot_id), ctx);
                }
                return;
            }
            ctx.actions.agent_action = Some(self.open_or_restore_worktree(root.clone()));
            self.send_cmd(
                RuntimeCommand::LoadDiffFiles {
                    root,
                    base_ref: None,
                },
                ctx,
            );
        }
        ctx.actions.request_redraw = true;
    }

    fn on_wake(&mut self, ctx: &mut HostContext<'_>) {
        if self
            .home_tree
            .pending
            .as_ref()
            .is_some_and(|(_, time)| time.elapsed() >= Duration::from_millis(350))
            && let Some((path, _)) = self.home_tree.pending.take()
            && self.bot_panel_tab == BotPanelTab::Files
            && home_tree::check(&self.home_tree.root, &path).is_ok_and(|k| k.is_file())
        {
            self.bot_file_preview = Some(read_bot_file_preview(&path, 65536));
            self.bot_panel_scroll = 0.;
            ctx.actions.request_redraw = true;
        }
        let sync_changed = self.drain_bot_sync();
        let (mut redraw, notices) = self.pump_runtime(ctx);
        redraw |= sync_changed;
        let previous_status = self.bot_sync_status.clone();
        self.maybe_auto_sync_bots();
        redraw |= previous_status != self.bot_sync_status;
        ctx.actions
            .notices
            .extend(std::mem::take(&mut self.runtime_notices));
        if self.drain_agy_quota_probe() {
            redraw = true;
        }
        ctx.actions.notices.extend(notices);
        if redraw {
            ctx.actions.request_redraw = true;
        }
    }

    fn on_file_opened(&mut self, ctx: &mut HostContext<'_>, source: ShellFileOpenSource) {
        self.enter_editor_mode(
            ctx,
            match source {
                ShellFileOpenSource::Agent => RightPaneMode::Review,
                ShellFileOpenSource::Tools => RightPaneMode::FullscreenEditor,
                ShellFileOpenSource::External => RightPaneMode::ExternalEditor,
            },
        );
    }

    fn on_external_files_opened(&mut self, ctx: &mut HostContext<'_>, paths: &[PathBuf]) {
        if paths.is_empty() && self.external_workspace.is_none() {
            return;
        }
        if self.right_mode != RightPaneMode::ExternalEditor {
            self.mode_before_external = Some(self.right_mode);
        }
        let ws = self
            .external_workspace
            .get_or_insert_with(ExternalWorkspace::default);
        ws.add_files(paths);
        self.right_mode = RightPaneMode::ExternalEditor;
        self.view = MainView::Session;
        self.focus = FocusTarget::None;
        self.diff_open = true;
        self.sync_layout_rects();
        ctx.actions.agent_action = Some(ShellAgentAction::Blur);
        ctx.actions.request_redraw = true;
    }

    fn on_external_files_synced(&mut self, ctx: &mut HostContext<'_>, paths: &[PathBuf]) {
        if paths.is_empty() {
            self.external_workspace = None;
        } else {
            let ws = self
                .external_workspace
                .get_or_insert_with(ExternalWorkspace::default);
            ws.sync_files(paths);
        }
        ctx.actions.request_redraw = true;
    }

    fn on_review_empty(&mut self, ctx: &mut HostContext<'_>) {
        if self.right_mode == RightPaneMode::ExternalEditor {
            self.external_workspace = None;
            self.exit_review_or_editor(ctx);
        } else if self.right_mode == RightPaneMode::Review {
            self.exit_review_or_editor(ctx);
        }
    }

    fn on_folder_picked(&mut self, ctx: &mut HostContext<'_>, path: Option<PathBuf>) {
        if self.accept_bots_folder(path.as_deref()) {
            ctx.actions.request_redraw = true;
            return;
        }
        let purpose = self.pending_folder.take();
        if matches!(purpose, Some(FolderPurpose::BotWorkspace)) {
            if let (Some(picked), Some(modal)) = (path, self.bot_modal.as_mut()) {
                modal.workspace_dir = Some(picked);
            }
            ctx.actions.request_redraw = true;
            return;
        }
        let Some(picked) = path else {
            return;
        };
        if self.is_bot_home(&picked) {
            ctx.actions
                .notices
                .push(t!("ade-nav-open-bot-home-only-from-bot").to_owned());
            return;
        }
        self.set_active_bot_id(None);
        // 若用户选中的是附属工作树，自动解析并归并到其主仓库项目下，同时把该工作树置为可见。
        let repo_root = winc_ade_runtime::worktree::resolve_repo_root(&picked);
        self.selected_project = Some(repo_root.clone());
        self.selected_worktree = Some(picked.clone());
        self.selected_diff_file = None;
        self.ensure_visible_worktree(&repo_root, &picked);
        self.save_visible_worktrees(&repo_root);
        self.save_ui_prefs();
        self.send_cmd(
            RuntimeCommand::AddProject {
                root: picked.clone(),
                name: None,
            },
            ctx,
        );
        self.send_cmd(RuntimeCommand::ListWorktrees { repo: repo_root }, ctx);
        ctx.actions.agent_action = Some(ShellAgentAction::OpenWorktree {
            path: picked.clone(),
            backend_key: None,
            system_prompt: None,
        });
        self.send_cmd(
            RuntimeCommand::LoadDiffFiles {
                root: picked,
                base_ref: None,
            },
            ctx,
        );
        ctx.actions.request_redraw = true;
    }

    fn on_window_event(&mut self, ctx: &mut HostContext<'_>, event: &WindowEvent) -> EventFlow {
        self.scale_factor = ctx.scale_factor;
        if self.bot_sync_modal.is_some() {
            match event {
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    button: MouseButton::Left,
                    ..
                } => {
                    if let Some(target) =
                        layout::hit_test(&self.last_hits, self.hover.0, self.hover.1)
                        && matches!(
                            target,
                            HitTarget::BotSyncUrlInput
                                | HitTarget::BotSyncPickFolder
                                | HitTarget::BotSyncUseDefaultFolder
                                | HitTarget::Maintenance(_)
                                | HitTarget::BotSyncToggleAuto
                                | HitTarget::BotSyncSave
                                | HitTarget::BotSyncCancel
                                | HitTarget::RefreshBotsFromRoot
                                | HitTarget::ClosePopovers
                        )
                    {
                        self.handle_hit(target, ctx);
                        ctx.actions.request_redraw = true;
                    }
                    return EventFlow::Handled;
                }
                WindowEvent::MouseWheel { .. } | WindowEvent::MouseInput { .. } => {
                    return EventFlow::Handled;
                }
                _ => {}
            }
        }
        match event {
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
                EventFlow::PassToHost
            }
            WindowEvent::CursorMoved { position, .. } => {
                let s = ctx.scale_factor.max(1.0);
                let (x, y) = ((position.x / s) as f32, (position.y / s) as f32);
                if let Some(button) = self.last_mode_button
                    && button.contains(x, y) != button.contains(self.hover.0, self.hover.1)
                {
                    ctx.actions.request_redraw = true;
                }
                self.hover = (x, y);
                if let Some(div) = self.dragging_divider {
                    let inner_w =
                        (self.last_layout.bounds.w - winc_theme::ISLAND_MARGIN * 2.0).max(1.0);
                    let half_gap = winc_theme::ISLAND_GAP * 0.5;
                    match div {
                        DragDivider::Nav => {
                            let new_w = (x - half_gap - self.last_layout.nav.x)
                                .clamp(NAV_MIN_WIDTH, NAV_MAX_WIDTH);
                            self.nav_ratio =
                                Some((new_w / inner_w).clamp(MIN_PANE_RATIO, MAX_PANE_RATIO));
                        }
                        DragDivider::Diff => {
                            let right_edge =
                                self.last_layout.bounds.right() - winc_theme::ISLAND_MARGIN;
                            if self.right_mode == RightPaneMode::Review {
                                let rest_w = (right_edge
                                    - (self.last_layout.nav.right() + winc_theme::ISLAND_GAP))
                                    .max(1.0);
                                let usable = (rest_w - winc_theme::ISLAND_GAP).max(1.0);
                                let min_pane = DIFF_MIN_WIDTH.min(usable * 0.5);
                                let new_w = (right_edge - (x + half_gap))
                                    .clamp(min_pane, (usable - min_pane).max(min_pane));
                                self.review_ratio = Some((new_w / usable).clamp(0.15, 0.85));
                            } else {
                                let new_w = (right_edge - (x + half_gap))
                                    .clamp(DIFF_MIN_WIDTH, DIFF_MAX_WIDTH);
                                self.right_ratio =
                                    Some((new_w / inner_w).clamp(MIN_PANE_RATIO, MAX_PANE_RATIO));
                            }
                        }
                    }
                    // 立即同步几何与原生面板区域，避免快速拖动时上一帧边界滞后。
                    self.sync_layout_rects();
                    ctx.actions.request_redraw = true;
                    return EventFlow::Handled;
                }
                let prev_divider = self.hover_divider;
                self.hover_divider = self.last_layout.divider_at(x, y);
                if self.hover_divider != prev_divider {
                    ctx.actions.request_redraw = true;
                }
                EventFlow::PassToHost
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => {
                let (x, y) = self.hover;
                if let Some(target) = layout::hit_test(&self.last_hits, x, y) {
                    let bot_id = match target {
                        HitTarget::OpenBot(bot_id) | HitTarget::ToggleBot(bot_id) => Some(bot_id),
                        _ => None,
                    };
                    if let Some(bot_id) = bot_id {
                        self.bot_menu = Some((bot_id, (x, y)));
                        ctx.actions.request_redraw = true;
                        return EventFlow::Handled;
                    }
                }
                if self.bot_menu.take().is_some() || self.wt_client_picker.take().is_some() {
                    ctx.actions.request_redraw = true;
                }
                EventFlow::PassToHost
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let (x, y) = self.hover;
                if self.quota_popover_open {
                    if let Some(target) = layout::hit_test(&self.last_quota_hits, x, y) {
                        self.handle_hit(target, ctx);
                    } else {
                        self.quota_popover_open = false;
                        ctx.actions.request_redraw = true;
                    }
                    return EventFlow::Handled;
                }
                if let Some(div) = self.last_layout.divider_at(x, y) {
                    self.dragging_divider = Some(div);
                    self.hover_divider = Some(div);
                    ctx.actions.request_redraw = true;
                    return EventFlow::Handled;
                }
                if let Some(target) = layout::hit_test(&self.last_hits, x, y) {
                    self.handle_hit(target, ctx);
                    return EventFlow::Handled;
                }
                if self.focus != FocusTarget::None
                    || self.client_picker_open
                    || self.wt_client_picker.is_some()
                    || self.wt_menu_project.is_some()
                {
                    self.focus = FocusTarget::None;
                    self.client_picker_open = false;
                    self.wt_client_picker = None;
                    self.wt_menu_project = None;
                    self.ime_preedit = None;
                    ctx.actions.request_redraw = true;
                }
                EventFlow::PassToHost
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                if let Some(div) = self.dragging_divider.take() {
                    if div == DragDivider::Nav || self.right_mode != RightPaneMode::Review {
                        self.save_ui_prefs();
                    }
                    ctx.actions.request_redraw = true;
                    return EventFlow::Handled;
                }
                EventFlow::PassToHost
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.handle_wheel(*delta, ctx);
                EventFlow::Handled
            }
            WindowEvent::KeyboardInput { event, .. } => self.handle_key_event(event, ctx),
            WindowEvent::Ime(ime) => {
                if self.focus == FocusTarget::None {
                    return EventFlow::PassToHost;
                }
                match ime {
                    Ime::Preedit(text, _) => {
                        self.ime_preedit = (!text.is_empty()).then(|| text.clone());
                        ctx.actions.request_redraw = true;
                    }
                    Ime::Commit(text) => {
                        self.ime_preedit = None;
                        if let Some(field) = self.active_field_mut() {
                            field.insert(text);
                        }
                        ctx.actions.request_redraw = true;
                    }
                    Ime::Disabled => {
                        self.ime_preedit = None;
                    }
                    Ime::Enabled => {}
                }
                EventFlow::Handled
            }
            WindowEvent::CursorLeft { .. } => {
                if self.dragging_divider.is_none()
                    && (self.hover_divider.take().is_some() || self.hover != (-1.0, -1.0))
                {
                    self.hover = (-1.0, -1.0);
                    ctx.actions.request_redraw = true;
                }
                EventFlow::PassToHost
            }
            _ => EventFlow::PassToHost,
        }
    }

    fn on_pointer_leave(&mut self) {
        if self.dragging_divider.is_none() {
            self.hover_divider = None;
            self.hover = (-1.0, -1.0);
        }
    }

    fn animating(&self) -> bool {
        self.nav_animating
    }

    fn bot_mentions(&self) -> Vec<winc_app::shell::ShellBotMention> {
        self.bot_records
            .iter()
            .filter_map(|rec| {
                let context =
                    bot_session_context(&self.active_bots_root(), rec, Some(&self.snapshot))?;
                let description = {
                    let trimmed = rec.system_prompt.trim();
                    if trimmed.is_empty() {
                        t!("ade-bot-role-suffix", backend = rec.backend.name())
                    } else {
                        trimmed.lines().next().unwrap_or(trimmed).to_owned()
                    }
                };
                Some(winc_app::shell::ShellBotMention {
                    workspace_binding: rec.workspace_dir.clone().map(|project| {
                        (
                            project,
                            BotHomePaths::from_record(&self.active_bots_root(), rec).home_dir,
                        )
                    }),
                    id: rec.id.clone(),
                    name: rec.name.clone(),
                    description,
                    context,
                })
            })
            .collect()
    }

    fn frame_meta(&self, viewport: (f32, f32)) -> FrameMeta {
        let (w, h) = viewport;
        let cursor_icon = if self.dragging_divider.is_some() || self.hover_divider.is_some() {
            Some(CursorIcon::ColResize)
        } else if let Some(target) = layout::hit_test(&self.last_hits, self.hover.0, self.hover.1) {
            Some(match target {
                HitTarget::FocusSearch | HitTarget::Composer | HitTarget::FocusWorktreeInput => {
                    CursorIcon::Text
                }
                _ => CursorIcon::Pointer,
            })
        } else {
            Some(CursorIcon::Default)
        };
        let mut caption_exclude_rects = self.last_caption_excludes.clone();
        // 顶栏高度内的分栏分隔条也必须排除出拖动标题栏区域，否则会被系统当成拖动窗口。
        let slop = 3.0;
        caption_exclude_rects.push(Rect::new(
            self.last_layout.nav_divider.x - slop,
            0.0,
            self.last_layout.nav_divider.w + slop * 2.0,
            DRAG_STRIP_HEIGHT,
        ));
        if let Some(d) = self.last_layout.diff_divider {
            caption_exclude_rects.push(Rect::new(
                d.x - slop,
                0.0,
                d.w + slop * 2.0,
                DRAG_STRIP_HEIGHT,
            ));
        }
        FrameMeta {
            base_rects: vec![(Rect::new(0.0, 0.0, w, h), self.last_frame_bg)],
            caption_drag_rect: Some(Rect::new(0.0, 0.0, w, DRAG_STRIP_HEIGHT)),
            caption_exclude_rects,
            ime_cursor: self.last_ime_cursor,
            cursor_icon,
            agent_rect: self.last_agent_rect,
            mode_switch_rect: self.last_mode_button,
            editor_rect: self.last_editor_rect,
            editor_review: self.right_mode == RightPaneMode::Review,
            tools_rect: self.last_tools_rect,
            tools_shell_content: self.shows_bot_tools(),
            tools_terminal_content: self.diff_open && self.right_mode == RightPaneMode::Terminal,
            tools_agent_content: self.diff_open
                && matches!(
                    self.right_mode,
                    RightPaneMode::Tools | RightPaneMode::FullscreenEditor
                )
                && self.active_bot_id.is_none()
                && self.worktree_agent_tab,
            tools_bot_context: self.active_bot_id.is_some(),
            git_branch_rect: self.last_git_branch_rect,
            proxy_status_rect: self.last_proxy_status_rect,
            capturing_pointer: self.dragging_divider.is_some() || self.quota_popover_open,
        }
    }

    fn draw(&mut self, ctx: &mut HostContext<'_>, frame: &mut Frame<'_>, bounds: Rect) {
        if let Some(view) = self.pending_right_tab_sync.take() {
            ctx.actions.switch_tools_view = Some(view);
        }
        self.scale_factor = ctx.scale_factor;
        self.last_frame_bg = ctx.palette.frame_bg;
        self.last_git_panel_cut = ctx.git.panel_cut;
        self.drain_bot_sync();
        self.maybe_auto_sync_bots();
        let _ = self.drain_agy_quota_probe();
        let _ = self.drain_codex_quota_probe();
        self.maybe_spawn_agy_quota_probe(ctx.agent_sessions, false);
        self.maybe_spawn_codex_quota_probe(ctx.agent_quotas, false);
        let client_order = Backend::ordered(ctx.agent_client_order);
        let next_quotas =
            self.build_connected_quotas(ctx.agent_sessions, ctx.agent_quotas, client_order);
        if next_quotas != self.last_quota_snapshots {
            self.last_quota_snapshots = next_quotas;
            let _ = self.runtime.send(RuntimeCommand::ReportAgentQuotas(
                self.last_quota_snapshots.clone(),
            ));
        }

        self.sync_agent_tabs(ctx.agent_sessions);
        self.flush_pending_dispatches(ctx);
        self.poll_host_dispatches(ctx.agent_sessions);
        let now = now_secs();
        let temp_worktrees_map = compute_temp_worktrees(&self.snapshot.dispatches);
        self.poll_temp_worktrees(&temp_worktrees_map, ctx.agent_sessions, now, ctx);
        let temp_worktrees: BTreeSet<PathBuf> = temp_worktrees_map.keys().cloned().collect();
        let temp_worktree_bots = temp_worktrees_map
            .iter()
            .filter_map(|(wt, meta)| meta.from_bot.as_ref().map(|bot| (wt.clone(), bot.clone())))
            .collect();
        let display_sessions = self.build_display_sessions(ctx.agent_sessions);
        sync_auto_expanded_worktrees(
            &mut self.expanded_worktrees,
            &mut self.auto_expanded_running,
            &display_sessions,
        );
        let session_bot_id = (self.view == MainView::Session)
            .then(|| {
                ctx.agent_sessions
                    .iter()
                    .find(|s| s.active && s.bot_id.is_some())
                    .and_then(|s| s.bot_id.as_deref())
            })
            .flatten()
            .map(str::to_owned);
        self.follow_bot_session(ctx.agent_sessions);
        if self.shows_bot_tools() {
            self.ensure_active_bot_id();
            if self.bot_panel_tab == BotPanelTab::Files && self.bot_file_preview.is_none() {
                if self.active_bot_id.is_some() {
                    if self.bot_home_files_cached_for.as_deref() != self.active_bot_id.as_deref() {
                        self.refresh_bot_home_files_cache();
                    }
                } else if !self.bot_home_files_cache.is_empty()
                    || self.bot_home_files_cached_for.is_some()
                {
                    self.bot_home_files_cache.clear();
                    self.bot_home_files_cached_for = None;
                }
            }
        }
        let active_worktree = self.selected_worktree.as_deref().filter(|_| {
            self.view == MainView::Session
                && !ctx
                    .agent_sessions
                    .iter()
                    .any(|s| s.active && s.bot_id.is_some())
        });
        let unread = unread_worktrees(
            &mut self.viewed_completions,
            ctx.agent_sessions,
            active_worktree,
        );
        let unread_bot_ids = unread_bots(
            &mut self.viewed_bot_completions,
            ctx.agent_sessions,
            session_bot_id.as_deref(),
        );
        let layout = AdeLayout::compute_with_bottom_cut(
            bounds,
            self.diff_open,
            self.right_mode,
            self.nav_ratio,
            self.right_ratio,
            self.review_ratio,
            self.last_git_panel_cut,
        );
        self.last_layout = layout;
        let delivery_items = effective_items(&self.snapshot.items, &self.ledger);
        let open_items_by_bot = if self.ledger.settings.0[4] {
            pending_counts(&delivery_items)
        } else {
            BTreeMap::new()
        };
        let (bot_item_groups, bot_dispatches, bot_sessions) = scope_bot_panel_data(
            &delivery_items,
            &self.snapshot.dispatches,
            &display_sessions,
            self.active_bot_id.as_deref(),
        );
        let bot_open_count = if self.active_bot_id.is_some() {
            bot_item_groups.received.len()
        } else {
            0
        };
        let active_bot_rec = self
            .active_bot_id
            .as_deref()
            .and_then(|id| self.bot_records.iter().find(|b| b.id == id));
        let bot_panel_files = if self.active_bot_id.is_some() {
            self.bot_home_files_cache.as_slice()
        } else {
            &[]
        };
        let bot_panel_state = BotPanelState {
            schedules: self
                .active_bot_id
                .as_ref()
                .and_then(|id| self.bot_schedules_cache.get(id))
                .map_or(&[], Vec::as_slice),
            schedule_runs: &self.snapshot.schedule_runs,
            active_bot_id: self.active_bot_id.as_deref(),
            active_bot_name: active_bot_rec.map(|b| b.name.as_str()),
            tab: self.bot_panel_tab,
            scroll: self.bot_panel_scroll,
            focus: self.bot_panel_focus.as_deref(),
            show_done: self.bot_panel_show_done,
            inline_action: self.bot_item_inline_action.as_ref(),
            items: bot_item_groups,
            sessions: bot_sessions,
            dispatches: bot_dispatches,
            total_open_items: bot_open_count,
            tree: &self.home_tree,
            files: bot_panel_files,
            file_preview: self.bot_file_preview.as_ref(),
        };
        let state = DrawState {
            layout,
            snapshot: &self.snapshot,
            view: self.view,
            backend: self.backend,
            selected_project: self.selected_project.as_ref(),
            selected_worktree: self.selected_worktree.as_ref(),
            diff_open: self.diff_open,
            ipc_active: self.external_daemon || self.embedded_ipc.is_some(),
            selected_diff_file: self.selected_diff_file.as_ref(),
            inbox_unread_only: self.inbox_unread_only,
            hover: self.hover,
            controls_left_inset: ctx.controls_left_inset,
            controls_right_inset: ctx.controls_right_inset,
            focus: self.focus,
            composer: &self.composer,
            wt_branch: &self.wt_branch,
            delivery_items: &delivery_items,
            ledger: &self.ledger,
            delivering: self.delivery_rx.is_some(),
            main_scroll: self.main_scroll,
            nav_scroll: self.nav_scroll,
            diff_scroll: self.diff_scroll,
            pending_remove: self.pending_remove.as_ref(),
            ime_preedit: self.ime_preedit.as_deref(),
            search: &self.search,
            search_open: self.search_open || !self.search.text().is_empty(),
            bots_collapsed: self.bots_collapsed,
            projects_collapsed: self.projects_collapsed,
            collapsed_projects: &self.collapsed_projects,
            external_workspace: self.external_workspace.as_ref(),
            bots: &self.bots,
            wt_input_project: self.wt_input_project.as_ref(),
            visible_worktrees: &self.visible_worktrees,
            temp_worktrees: &temp_worktrees,
            temp_worktree_bots: &temp_worktree_bots,
            wt_menu_project: self.wt_menu_project.as_ref(),
            wt_client_picker: self
                .wt_client_picker
                .as_ref()
                .map(|(repo, wt)| (repo.as_path(), wt.as_path())),
            client_picker_open: self.client_picker_open,
            bot_sync_modal: self.bot_sync_modal.as_ref().map(|m| {
                let (policy, phase, last_success, refresh_label) = self.bot_sync_view_text();
                draw::BotSyncModalState {
                    buttons: if m.panel.open {
                        let a = &m.panel;
                        let p = &a.policy;
                        let bot = self.bot_records.get(a.index);
                        let flag = |on| {
                            if on {
                                t!("ade-common-on")
                            } else {
                                t!("ade-common-off")
                            }
                        };
                        let weekdays = [
                            t!("ade-maint-weekday-0"),
                            t!("ade-maint-weekday-1"),
                            t!("ade-maint-weekday-2"),
                            t!("ade-maint-weekday-3"),
                            t!("ade-maint-weekday-4"),
                            t!("ade-maint-weekday-5"),
                            t!("ade-maint-weekday-6"),
                        ];
                        vec![
                            t!(
                                "ade-maint-mode-label",
                                mode = [
                                    t!("ade-maint-mode-manual"),
                                    t!("ade-maint-mode-daily"),
                                    t!("ade-maint-mode-weekly"),
                                ]
                                .get(p.mode as usize)
                                .copied()
                                .unwrap_or(t!("ade-common-off")),
                            ),
                            t!(
                                "ade-maint-weekday",
                                day = weekdays.get(p.day as usize).copied().unwrap_or(weekdays[0]),
                            ),
                            t!("ade-maint-hour", hour = format!("{:02}", p.hour)),
                            t!("ade-maint-minute", minute = format!("{:02}", p.minute)),
                            format!("20 KiB {}", flag(p.capacity)),
                            t!(
                                "ade-maint-switch-bot",
                                name = bot.map_or(t!("ade-common-none"), |b| b.name.as_str()),
                            ),
                            t!(
                                "ade-maint-participate",
                                flag = flag(bot.is_some_and(
                                    |b| b.memory_enabled && !p.excluded.contains(&b.id)
                                )),
                            ),
                            t!("ade-maint-daily-clean", flag = flag(p.clean)),
                            t!("ade-maint-days-tmp", days = p.days[0]),
                            t!("ade-maint-days-log", days = p.days[1]),
                            t!("ade-maint-days-dispatch", days = p.days[2]),
                            t!("ade-maint-run-now").to_owned(),
                            if a.preview.is_some() {
                                t!("ade-maint-confirm-clean")
                            } else {
                                t!("ade-maint-preview-clean")
                            }
                            .to_owned(),
                            a.note.clone(),
                            t!("ade-maint-footer-note").to_owned(),
                            self.cleanup_label(bot),
                            self.maintenance_label(bot),
                        ]
                    } else {
                        vec![]
                    },
                    url: &m.url,
                    root: m.root.as_deref(),
                    auto_sync: m.auto_sync,
                    status: m.error.as_deref().or(self.bot_sync_status.as_deref()),
                    in_flight: self.bot_sync_in_flight,
                    policy,
                    phase,
                    last_success,
                    refresh_label,
                }
            }),
            bot_modal: self.bot_modal.as_ref().map(|m| BotModalState {
                editing: m.editing_bot_id.is_some(),
                name: &m.name,
                avatar: m.avatar.as_deref(),
                color: m.color,
                backend: m.backend,
                prompt: &m.prompt,
                workspace_dir: m.workspace_dir.as_ref(),
                memory_enabled: m.memory_enabled,
            }),
            bot_menu: self.bot_menu.as_ref().map(|(id, pos)| BotMenuState {
                bot_id: id.as_str(),
                pos: *pos,
            }),
            expanded_worktrees: &self.expanded_worktrees,
            active_divider: self.dragging_divider.or(self.hover_divider),
            mount_real_agent: true,
            right_mode: self.right_mode,
            shows_bot_tools: self.shows_bot_tools(),
            editor_lock: ctx.editor_lock,
            git: &ctx.git,
            proxy: ctx.proxy,
            agent_sessions: &display_sessions,
            viewed_completions: &self.viewed_completions,
            viewed_bot_completions: &self.viewed_bot_completions,
            unread_worktrees: &unread,
            unread_bots: &unread_bot_ids,
            open_items_by_bot: &open_items_by_bot,
            active_worktree,
            agent_quotas: &self.last_quota_snapshots,
            quota_popover_open: self.quota_popover_open,
            quota_refreshing: self.agy_probe_in_flight || self.codex_probe_in_flight,
            client_order,
            now_secs: now,
            bot_panel: bot_panel_state,
        };
        let out = draw::draw_shell(frame, ctx.palette, ctx.fonts, &state);
        self.last_hits = out.hits;
        self.nav_animating = out.nav_animating;
        self.last_caption_excludes = out.caption_excludes;
        self.last_ime_cursor = out.ime_cursor;
        self.last_agent_rect = out.agent_rect;
        self.last_mode_button = out.mode_button;
        self.last_editor_rect = out.editor_rect;
        self.last_tools_rect = out.tools_rect;
        self.last_git_branch_rect = out.git_branch_rect;
        self.last_proxy_status_rect = out.proxy_status_rect;
        self.last_quota_anchor_rect = out.quota_anchor_rect;
        self.nav_max_scroll = out.nav_max_scroll;
        self.main_max_scroll = out.main_max_scroll;
        self.diff_max_scroll = out.diff_max_scroll;
        self.bot_panel_max_scroll = out.bot_panel_max_scroll;
        if let Some(scroll) = out.bot_panel_scroll_to {
            self.bot_panel_scroll = scroll;
            self.bot_panel_focus = None;
            ctx.actions.request_redraw = true;
        }
        self.nav_scroll = self.nav_scroll.clamp(0.0, self.nav_max_scroll);
        self.main_scroll = self.main_scroll.clamp(0.0, self.main_max_scroll);
        self.diff_scroll = self.diff_scroll.clamp(0.0, self.diff_max_scroll);
        self.bot_panel_scroll = self.bot_panel_scroll.clamp(0.0, self.bot_panel_max_scroll);
    }

    fn draw_overlay(&mut self, ctx: &mut HostContext<'_>, frame: &mut Frame<'_>, bounds: Rect) {
        if let Some(button) = self.last_mode_button {
            draw::draw_mode_button(
                frame,
                ctx.palette,
                ctx.fonts,
                bounds,
                button,
                button.contains(self.hover.0, self.hover.1) && !self.quota_popover_open,
                self.last_layout.review.is_some(),
            );
        }
        if !self.quota_popover_open {
            self.last_quota_hits.clear();
            return;
        }
        self.last_quota_hits = draw::draw_quota_popover_overlay(
            frame,
            ctx.palette,
            ctx.fonts,
            bounds,
            self.last_quota_anchor_rect,
            self.hover,
            &self.last_quota_snapshots,
            self.agy_probe_in_flight || self.codex_probe_in_flight,
            now_secs(),
        );
    }

    fn on_exit(&mut self) {
        self.save_ui_prefs();
        self.save_agent_tabs_if_dirty();
        self.runtime.shutdown();
    }
}

