//! Krabo 外壳（`ShellHost`）宿主桥接层：向反转控制外壳提供字体、窗口按钮避让、锁状态、
//! Git/代理状态、布局同步与动作回放。独立成子模块以减少 `app.rs` 相对上游的修改面。

use super::*;

impl App {
    /// 构造供反转控制外壳读取的字体字号与基线度量。
    fn shell_fonts(&self) -> crate::shell::ShellFonts {
        crate::shell::ShellFonts {
            ui: self.fonts.ui,
            ui_small: self.fonts.ui_small,
            code: self.fonts.code,
            ui_ascent: self.metrics.ui.ascent,
            ui_descent: self.metrics.ui.descent,
            ui_line_height: (self.metrics.ui.ascent + self.metrics.ui.descent + 4.0)
                .max(self.fonts.ui + 4.0),
            ui_cap_height: self.metrics.ui.cap_height,
            mono_line_height: (self.metrics.mono.ascent + self.metrics.mono.descent + 4.0)
                .max(self.fonts.line_height),
        }
    }

    /// 顶栏右侧原生窗口控制按钮占据的宽度（逻辑像素）。
    pub(in crate::app) fn shell_controls_right_inset(&self) -> f32 {
        #[cfg(target_os = "macos")]
        {
            0.0
        }
        #[cfg(not(target_os = "macos"))]
        {
            if !self.window.controls || self.window.fullscreen {
                return 0.0;
            }
            let count = self.window.buttons.right.len();
            if count == 0 {
                0.0
            } else {
                count as f32 * BUTTON + (count - 1) as f32 * BUTTON_GAP + 8.0
            }
        }
    }

    fn shell_editor_lock(&self) -> Option<crate::shell::ShellEditorLock> {
        self.shell_meta.editor_rect?;
        let doc = self.editor.active()?;
        let locked = doc.readonly_reason().is_some();
        let toggleable = doc.can_lock() || doc.preview_lockable();
        Some(crate::shell::ShellEditorLock { locked, toggleable })
    }

    fn shell_git_status(&self) -> crate::shell::ShellGitStatus {
        let mut out = crate::shell::ShellGitStatus {
            branch_picker_open: self.branch_picker_from(GitAnchor::Status),
            panel_available: self.git_panel_button(),
            panel_open: self.git_panel_shown(),
            panel_cut: self.git_panel_shell_cut(),
            ..Default::default()
        };
        if self.git_enabled()
            && let Some(status) = self.git.status.as_ref()
            && let Some(head) = status.head.as_ref()
        {
            out.branch = Some(match head {
                winc_editor::git::Head::Branch(name) => name.clone(),
                winc_editor::git::Head::Detached(oid) => format!("({oid})"),
            });
            out.ahead = status.ahead;
            out.behind = status.behind;
            out.activity = if let Some(running) = &self.git.branch.running {
                Some(winc_i18n::t!(
                    "workspace-status-branch-running",
                    task = running.as_str()
                ))
            } else {
                status.operation.map(|op| {
                    let operation = op.label();
                    winc_i18n::t!("workspace-status-branch-operation", operation = operation)
                })
            };
        }
        out
    }

    fn shell_proxy_status() -> Option<crate::shell::ShellProxyStatus> {
        use crate::shell::ShellProxyStatus;
        use winc_editor::proxy::{SourceKind, TunnelStatus};
        let snapshot = winc_editor::proxy::status();
        let show = matches!(snapshot.source, SourceKind::Ssh | SourceKind::Custom)
            || snapshot.bridge_port.is_some();
        if !show {
            return Some(ShellProxyStatus::DefaultNetwork);
        }
        Some(match (&snapshot.source, &snapshot.tunnel) {
            (SourceKind::Ssh, TunnelStatus::Ready { .. }) => ShellProxyStatus::Connected,
            (
                SourceKind::Ssh,
                TunnelStatus::Connecting { .. } | TunnelStatus::Reconnecting { .. },
            ) => ShellProxyStatus::Connecting,
            (SourceKind::Ssh, TunnelStatus::Failed { .. }) => ShellProxyStatus::Failed,
            (SourceKind::Ssh, TunnelStatus::Stopped | TunnelStatus::Disabled) => {
                ShellProxyStatus::Stopped
            }
            _ => ShellProxyStatus::Active,
        })
    }

    pub(crate) fn sync_shell_status_hits(&mut self) {
        self.hits
            .status
            .retain(|&(_, item)| !matches!(item, StatusItem::Branch | StatusItem::Proxy));
        if let Some(rect) = self.shell_meta.git_branch_rect {
            self.hits.status.push((rect, StatusItem::Branch));
        }
        if let Some(rect) = self.shell_meta.proxy_status_rect {
            self.hits.status.push((rect, StatusItem::Proxy));
        }
    }

    fn toggle_shell_editor_lock(&mut self) {
        let Some(doc) = self.editor.active() else {
            return;
        };
        if doc.preview_lockable() {
            let (id, lock) = (doc.id, !doc.is_preview_locked());
            if let Some(doc) = self.editor.document_mut(id) {
                doc.set_preview_locked(lock);
            }
            self.request_redraw();
            return;
        }
        if let Some(reason) = doc.unwritable_reason() {
            self.flash(reason);
            return;
        }
        if self.editor.all_locked() {
            let id = doc.id;
            self.editor.set_all_locked(false);
            if self.shell_review_previous_all_locked.is_none()
                && let Some(doc) = self.editor.document_mut(id)
            {
                doc.set_locked(false);
            }
            self.reset_blink();
            self.request_redraw();
        } else {
            self.toggle_read_only();
        }
    }

    /// 临时取出 `shell` 执行回调并归还，避免与 `HostContext` 借用产生冲突。
    pub(crate) fn with_shell<R>(
        &mut self,
        f: impl FnOnce(&mut dyn crate::shell::ShellHost, &mut crate::shell::HostContext<'_>) -> R,
    ) -> Option<R> {
        let mut shell = self.shell.take()?;
        let viewport = (self.layout.window.w, self.layout.window.h);
        let scale_factor = self
            .window
            .handle
            .as_ref()
            .map_or(1.0, |w| w.scale_factor());
        let controls_left_inset = self.left_end();
        let controls_right_inset = self.shell_controls_right_inset();
        let fonts = self.shell_fonts();
        let mut actions = crate::shell::HostActions::default();
        let palette = Arc::clone(&self.palette);
        let agent_sessions = self.collect_shell_agent_sessions();
        let agent_quotas = self.collect_shell_agent_quotas();
        let editor_lock = self.shell_editor_lock();
        let git = self.shell_git_status();
        let proxy = Self::shell_proxy_status();
        let bot_mentions = shell.bot_mentions();
        let result = {
            let mut clipboard = ShellClipboardAdapter(&mut self.clipboard);
            let mut ctx = crate::shell::HostContext {
                viewport,
                scale_factor,
                controls_left_inset,
                controls_right_inset,
                palette: &palette,
                fonts,
                clipboard: &mut clipboard,
                agent_sessions: &agent_sessions,
                agent_client_order: self.config.agent_client_order(),
                agent_quotas: &agent_quotas,
                editor_lock,
                git,
                proxy,
                actions: &mut actions,
            };
            f(shell.as_mut(), &mut ctx)
        };
        if let Some(panel) = self.agent.as_mut() {
            panel.bot_mentions = bot_mentions;
        }
        self.shell = Some(shell);
        self.run_shell_actions(actions);
        Some(result)
    }

    /// 刷新并缓存外壳的当前帧 [`crate::shell::FrameMeta`]。
    pub(crate) fn refresh_shell_meta(&mut self, viewport: (f32, f32)) {
        if let Some(shell) = self.shell.as_ref() {
            self.shell_meta = shell.frame_meta(viewport);
        }
    }

    /// 在 `frame` 上绘制挂载的外壳主内容区。
    pub(crate) fn shell_draw(&mut self, frame: &mut cpui_render::Frame<'_>, bounds: Rect) {
        let Some(mut shell) = self.shell.take() else {
            return;
        };
        let viewport = (bounds.w, bounds.h);
        let scale_factor = self
            .window
            .handle
            .as_ref()
            .map_or(1.0, |w| w.scale_factor());
        let controls_left_inset = self.left_end();
        let controls_right_inset = self.shell_controls_right_inset();
        let fonts = self.shell_fonts();
        let mut actions = crate::shell::HostActions::default();
        let palette = Arc::clone(&self.palette);
        let agent_sessions = self.collect_shell_agent_sessions();
        let agent_quotas = self.collect_shell_agent_quotas();
        let editor_lock = self.shell_editor_lock();
        let git = self.shell_git_status();
        let proxy = Self::shell_proxy_status();
        {
            let mut clipboard = ShellClipboardAdapter(&mut self.clipboard);
            let mut ctx = crate::shell::HostContext {
                viewport,
                scale_factor,
                controls_left_inset,
                controls_right_inset,
                palette: &palette,
                fonts,
                clipboard: &mut clipboard,
                agent_sessions: &agent_sessions,
                agent_client_order: self.config.agent_client_order(),
                agent_quotas: &agent_quotas,
                editor_lock,
                git,
                proxy,
                actions: &mut actions,
            };
            shell.draw(&mut ctx, frame, bounds);
        }
        self.shell = Some(shell);
        self.run_shell_actions(actions);
    }

    /// 在所有原生挂载面板绘制完成后叠加外壳浮窗。
    pub(crate) fn shell_draw_overlay(&mut self, frame: &mut cpui_render::Frame<'_>, bounds: Rect) {
        let Some(mut shell) = self.shell.take() else {
            return;
        };
        let viewport = (bounds.w, bounds.h);
        let scale_factor = self
            .window
            .handle
            .as_ref()
            .map_or(1.0, |w| w.scale_factor());
        let controls_left_inset = self.left_end();
        let controls_right_inset = self.shell_controls_right_inset();
        let fonts = self.shell_fonts();
        let mut actions = crate::shell::HostActions::default();
        let palette = Arc::clone(&self.palette);
        let agent_sessions = self.collect_shell_agent_sessions();
        let agent_quotas = self.collect_shell_agent_quotas();
        let editor_lock = self.shell_editor_lock();
        let git = self.shell_git_status();
        let proxy = Self::shell_proxy_status();
        {
            let mut clipboard = ShellClipboardAdapter(&mut self.clipboard);
            let mut ctx = crate::shell::HostContext {
                viewport,
                scale_factor,
                controls_left_inset,
                controls_right_inset,
                palette: &palette,
                fonts,
                clipboard: &mut clipboard,
                agent_sessions: &agent_sessions,
                agent_client_order: self.config.agent_client_order(),
                agent_quotas: &agent_quotas,
                editor_lock,
                git,
                proxy,
                actions: &mut actions,
            };
            shell.draw_overlay(&mut ctx, frame, bounds);
        }
        self.shell = Some(shell);
        self.run_shell_actions(actions);
    }

    /// 通知外壳宿主刚从 Agent 或功能区打开了文件/Diff，以便自动切换右栏模式。
    pub(in crate::app) fn notify_shell_file_opened(
        &mut self,
        source: crate::shell::ShellFileOpenSource,
    ) {
        if self.shell.is_some() {
            // 审阅区默认只读预览；从右侧功能区或外部文件打开进入编辑器时恢复可读写，均可在底部状态栏手动切换。
            match source {
                crate::shell::ShellFileOpenSource::Agent => {
                    // Save the pre-review preference before applying the temporary lock.
                    self.shell_review_previous_all_locked
                        .get_or_insert_with(|| self.editor.all_locked());
                    self.editor.set_all_locked(true);
                }
                crate::shell::ShellFileOpenSource::Tools
                | crate::shell::ShellFileOpenSource::External => self.editor.set_all_locked(false),
            }
            self.reset_blink();
            self.with_shell(|shell, ctx| shell.on_file_opened(ctx, source));
            self.refresh_shell_meta((self.layout.window.w, self.layout.window.h));
            self.apply_shell_layout();
            if self.shell_meta.editor_review {
                self.editor.set_all_locked(true);
            }
            self.reset_blink();
            self.request_redraw();
        }
    }

    pub(in crate::app) fn notify_shell_review_empty(&mut self) {
        if self.shell.is_some() {
            self.with_shell(|shell, ctx| shell.on_review_empty(ctx));
            self.refresh_shell_meta((self.layout.window.w, self.layout.window.h));
            self.apply_shell_layout();
            self.request_redraw();
        }
    }

    /// 按外壳当前帧上报的 `tools_rect` 与 `editor_rect` 映射经典侧栏与编辑区布局矩形。
    pub(crate) fn apply_shell_layout(&mut self) {
        if self.shell.is_none() {
            return;
        }
        if self.shell_meta.editor_review {
            if self.shell_review_previous_all_locked.is_none() {
                self.shell_review_previous_all_locked = Some(self.editor.all_locked());
                self.editor.set_all_locked(true);
                self.reset_blink();
            }
        } else if let Some(previous) = self.shell_review_previous_all_locked.take() {
            self.editor.set_all_locked(previous);
            self.reset_blink();
        }
        if (self.shell_meta.tools_shell_content
            || self.shell_meta.tools_terminal_content
            || self.shell_meta.tools_agent_content
            || self.shell_meta.tools_rect.is_none())
            && matches!(
                self.focus,
                Focus::Tree
                    | Focus::TreeFilter
                    | Focus::GlobalQuery
                    | Focus::GlobalReplace
                    | Focus::GlobalInclude
                    | Focus::GlobalExclude
                    | Focus::Results
                    | Focus::CommitMessage
                    | Focus::CommitList
                    | Focus::Outline
            )
        {
            self.set_focus(if self.shell_meta.editor_rect.is_some() {
                Focus::Editor
            } else {
                Focus::Agent
            });
        }
        self.layout.terminal = Rect::default();
        self.layout.other_terminal = Rect::default();
        self.layout.terminal_divider = Rect::default();
        self.layout.other_terminal_divider = Rect::default();
        if self.shell_meta.tools_terminal_content
            && self.terminal.primary.open
            && let Some(tools) = self.shell_meta.tools_rect
        {
            self.layout.terminal = Rect::new(
                tools.x,
                tools.y + TOP_BAR,
                tools.w,
                (tools.h - TOP_BAR).max(0.0),
            );
        }
        let terminal_visible = if self.terminal_in_editor() {
            self.shell_meta.editor_rect.is_some()
        } else {
            self.active_terminal_dock_card().h > 0.0
        };
        if !terminal_visible {
            self.hits.terminal.clear();
            self.hits.terminal_groups.clear();
            self.terminal.find = None;
            self.terminal.rename = None;
        }
        if self.focus.in_terminal() && !terminal_visible {
            self.set_focus(if self.shell_meta.editor_rect.is_some() {
                Focus::Editor
            } else {
                Focus::Agent
            });
        }
        self.layout.splitter = Rect::default();
        self.layout.project_windows = Rect::default();
        self.layout.outline = Rect::default();
        self.layout.tree_filter = Rect::default();
        let status_h = winc_theme::STATUS_HEIGHT.min(self.layout.window.h);
        self.layout.status = Rect::new(
            self.layout.window.x,
            self.layout.window.bottom() - status_h,
            self.layout.window.w,
            status_h,
        );
        self.sync_shell_status_hits();
        self.place_git_panel();
        if let Some(tools) = self.shell_meta.tools_rect {
            self.panels.sidebar.visible = true;
            self.layout.sidebar = tools;
            self.layout.sidebar_button = Rect::new(
                tools.x + 8.0,
                tools.y + (TOP_BAR - BUTTON) * 0.5,
                0.0,
                BUTTON,
            );
            self.layout.sidebar_header =
                Rect::new(tools.x, tools.y + TOP_BAR, tools.w, SIDEBAR_HEADER);
            self.layout.tree = Rect::new(
                tools.x,
                self.layout.sidebar_header.bottom(),
                tools.w,
                (tools.bottom() - self.layout.sidebar_header.bottom()).max(0.0),
            );
            if self.shell_meta.tools_shell_content
                || self.shell_meta.tools_terminal_content
                || self.shell_meta.tools_agent_content
            {
                self.layout.sidebar_header = Rect::default();
                self.layout.tree = Rect::default();
                self.hits.project = Rect::default();
                self.hits.tree_tools.clear();
                self.hits.tree_more = None;
                self.hits.tree_hovered = None;
                self.hits.tree_segments.clear();
                self.hits.plugin_sidebar.clear();
                self.hits.commit.clear();
                self.hits.search_open_folder = None;
                self.panels.tree.overflow = None;
                self.panels.global.overflow = None;
                self.git.commit.overflow = None;
                if !self.shell_meta.tools_agent_content {
                    self.panels.sidebar.agent_events.clear_hits();
                }
            } else {
                self.panels.sidebar.agent_events.clear_hits();
            }
        } else {
            self.layout.sidebar = Rect::default();
            self.layout.sidebar_header = Rect::default();
            self.layout.tree = Rect::default();
        }
        if let Some(ed) = self.shell_meta.editor_rect {
            let gutter_w = self.layout.gutter.w.max(48.0).min(ed.w * 0.25);
            let can_preview = self.editor.active().is_some_and(|d| d.can_preview());
            let is_md = self
                .editor
                .active()
                .is_some_and(|d| d.preview_kind() == Some(winc_editor::PreviewKind::Markdown));
            let preview_w = if can_preview {
                winc_layout::preview_group_width(is_md).min((ed.w - TAB_INSET * 2.0).max(0.0))
            } else {
                0.0
            };
            let preview_gap = if preview_w > 0.0 { TAB_GAP } else { 0.0 };
            self.layout.top_bar = Rect::new(ed.x, ed.y, ed.w, TOP_BAR);
            self.layout.preview = if preview_w > 0.0 {
                Rect::new(
                    (ed.right() - TAB_INSET - preview_w).max(ed.x),
                    ed.y + (TOP_BAR - BUTTON) * 0.5,
                    preview_w,
                    BUTTON,
                )
            } else {
                Rect::default()
            };
            self.layout.tabs = Rect::new(
                ed.x + TAB_INSET,
                ed.y,
                (ed.w - TAB_INSET * 2.0 - preview_w - preview_gap).max(0.0),
                TOP_BAR,
            );
            self.layout.plugin_toolbar = Rect::default();
            let body_y = ed.y + TOP_BAR;
            let body_h = (ed.h - TOP_BAR).max(0.0);
            let split_active = can_preview
                && self
                    .editor
                    .active()
                    .is_some_and(|d| d.preview_mode() == winc_editor::PreviewMode::Split)
                && ed.w >= 480.0;
            if split_active {
                let divider_w = 4.0;
                let left_w = ((ed.w - divider_w) * 0.5).floor().max(1.0);
                let right_w = (ed.w - divider_w - left_w).max(1.0);
                self.layout.editor = Rect::new(ed.x, body_y, left_w, body_h);
                self.layout.split_divider = Rect::new(ed.x + left_w, body_y, divider_w, body_h);
                self.layout.split = Rect::new(ed.x + left_w + divider_w, body_y, right_w, body_h);
            } else {
                self.layout.split = Rect::default();
                self.layout.split_divider = Rect::default();
                self.layout.editor = Rect::new(ed.x, body_y, ed.w, body_h);
            }
            let eff_gutter_w = gutter_w.min(self.layout.editor.w * 0.25);
            self.layout.gutter = Rect::new(
                self.layout.editor.x,
                self.layout.editor.y,
                eff_gutter_w,
                self.layout.editor.h,
            );
            self.layout.text = Rect::new(
                self.layout.gutter.right(),
                self.layout.editor.y,
                (self.layout.editor.w - eff_gutter_w).max(0.0),
                self.layout.editor.h,
            );
            let search_rows = if self.bars.find.open && self.editor.active.is_some() {
                self.bars.find.row_heights()
            } else {
                (0.0, 0.0)
            };
            self.layout.search_find_h = search_rows.0;
            self.layout.search = if search_rows.0 > 0.0 {
                let w = winc_layout::SEARCH_WIDTH
                    .min(self.layout.editor.w - 48.0)
                    .max(0.0);
                Rect::new(
                    self.layout.editor.right() - winc_theme::SCROLLBAR_HIT - 8.0 - w,
                    self.layout.editor.y + 8.0,
                    w,
                    search_rows.0 + search_rows.1,
                )
            } else {
                Rect::default()
            };
        } else {
            self.layout.editor = Rect::default();
            self.layout.gutter = Rect::default();
            self.layout.text = Rect::default();
            self.layout.tabs = Rect::default();
            self.layout.top_bar = Rect::default();
            self.layout.preview = Rect::default();
            self.layout.split = Rect::default();
            self.layout.split_divider = Rect::default();
            self.layout.search = Rect::default();
            self.layout.search_find_h = 0.0;
        }
    }

    /// 通知外壳进程即将退出。
    pub(crate) fn shell_exit(&mut self) {
        if let Some(shell) = self.shell.as_mut() {
            shell.on_exit();
        }
    }

    /// 执行外壳在回调中上报的轻量宿主动作。
    fn run_shell_actions(&mut self, actions: crate::shell::HostActions) {
        if let Some(cwd) = actions.open_terminal {
            self.refresh_shell_meta((self.layout.window.w, self.layout.window.h));
            self.open_shell_terminal(cwd.cwd);
        }
        if actions.open_settings {
            self.open_settings_target(crate::winc::SettingsTarget::Default);
        }
        if actions.pick_folder {
            self.choose_folder_to_open();
        }
        if actions.toggle_editor_lock {
            self.toggle_shell_editor_lock();
        }
        if let Some(rect) = actions.toggle_git_branch_picker {
            self.shell_meta.git_branch_rect = Some(rect);
            self.sync_shell_status_hits();
            if self.branch_picker_from(GitAnchor::Status) {
                self.close_picker();
            } else {
                self.open_branch_picker(GitAnchor::Status);
            }
        }
        if let Some(view) = actions.switch_tools_view {
            use crate::shell::ShellToolsView;
            match view {
                ShellToolsView::Files => self.show_files(),
                ShellToolsView::Search => self.show_global_search(false, None),
                ShellToolsView::Commit if self.git.root.is_some() => self.show_commit(),
                ShellToolsView::Commit => self.show_files(),
            }
        }
        if actions.toggle_git_panel {
            self.click_git_panel_button();
        }
        if let Some(rect) = actions.toggle_proxy_menu {
            self.shell_meta.proxy_status_rect = Some(rect);
            self.sync_shell_status_hits();
            if self.overlays.menu_button == Some(MenuButton::Status(StatusItem::Proxy)) {
                self.dismiss_popup();
            } else {
                self.open_status_menu(StatusItem::Proxy);
            }
        }
        if let Some(cmd) = actions.agent_action {
            match cmd {
                crate::shell::ShellAgentAction::OpenWorktree {
                    path,
                    backend_key,
                    system_prompt,
                } => {
                    self.mount_shell_agent(path, backend_key.as_deref(), system_prompt);
                }
                crate::shell::ShellAgentAction::RestoreTabs { bot_id, path, tabs } => {
                    self.restore_shell_tabs(path, bot_id, tabs);
                }
                crate::shell::ShellAgentAction::OpenSession {
                    bot_id,
                    path,
                    backend_key,
                    session_id,
                } => {
                    self.open_shell_session(path, bot_id, &backend_key, session_id);
                }
                crate::shell::ShellAgentAction::CloseSession {
                    bot_id,
                    path,
                    backend_key,
                    session_id,
                } => {
                    self.close_shell_session(path, bot_id, &backend_key, &session_id);
                }
                crate::shell::ShellAgentAction::NewSession {
                    bot_id,
                    restore,
                    path,
                    backend_key,
                    system_prompt,
                } => {
                    if !restore.is_empty() {
                        self.restore_shell_tabs(path.clone(), bot_id.clone(), restore);
                    }
                    self.new_shell_session(path, &backend_key, system_prompt, bot_id);
                }
                crate::shell::ShellAgentAction::DispatchSession {
                    dispatch_id,
                    title,
                    restore,
                    path,
                    backend_key,
                    brief,
                    model,
                    effort,
                    permissions,
                } => {
                    self.dispatch_shell_session(
                        path,
                        &backend_key,
                        dispatch_id,
                        title,
                        brief,
                        restore,
                        model,
                        effort,
                        permissions,
                    );
                }
                crate::shell::ShellAgentAction::Hide => {
                    self.hide_shell_agent();
                }
                crate::shell::ShellAgentAction::Blur => {
                    self.blur_shell_agent();
                }
            }
        }
        if let Some((path, source)) = actions.open_file {
            if matches!(source, crate::shell::ShellFileOpenSource::External) {
                self.enter_shell_external_workspace(&[path]);
            } else if winc_backend::fs::is_file(&path) {
                self.open_path(&path);
                self.notify_shell_file_opened(source);
            } else {
                self.notify(
                    NoticeKind::Warning,
                    format!("文件不存在或无法打开：{}", path.display()),
                );
            }
        }
        if let Some(action) = actions.external_action {
            self.run_shell_external_action(action);
        }
        for notice in actions.notices {
            self.notify(NoticeKind::Info, notice);
        }
        if actions.request_redraw {
            self.request_redraw();
        }
    }
}

struct ShellClipboardAdapter<'a>(&'a mut editor::clipboard::Clipboard);

impl crate::shell::ShellClipboard for ShellClipboardAdapter<'_> {
    fn get_text(&mut self) -> Option<String> {
        self.0.text()
    }

    fn set_text(&mut self, text: String) {
        let _ = self.0.set_text(text, false);
    }
}

