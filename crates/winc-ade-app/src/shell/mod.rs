//! `WincAdeShell` 主外壳状态、构造器与基础持久化/布局辅助。

use crate::*;

mod bot_sync;
mod hit;
mod host;
mod input;
mod quota;
mod runtime;
mod sessions;

pub(crate) use bot_sync::{BotModalDraft, BotSyncModalDraft, BotSyncPhase, Panel};
#[cfg(test)]
pub(crate) use bot_sync::format_bot_sync_error;
#[cfg(test)]
pub(crate) use host::select_right_tab;

/// ADE 主窗口外壳状态。
pub struct WincAdeShell {
    pub(crate) wake: AppWake,
    pub(crate) runtime: RuntimeClient,
    pub(crate) snapshot: RuntimeSnapshot,
    pub(crate) view: MainView,
    pub(crate) backend: Backend,
    pub(crate) selected_project: Option<PathBuf>,
    pub(crate) selected_worktree: Option<PathBuf>,
    pub(crate) diff_open: bool,
    pub(crate) ipc_enabled: bool,
    pub(crate) external_daemon: bool,
    pub(crate) embedded_ipc: Option<EmbeddedIpcHandle>,
    pub(crate) right_mode: RightPaneMode,
    /// 外部文件临时项目工作区（仅在有外部文件打开期间存在）。
    pub(crate) external_workspace: Option<ExternalWorkspace>,
    /// 进入 `ExternalEditor` 前的右边栏模式，退出后恢复。
    pub(crate) mode_before_external: Option<RightPaneMode>,
    /// 启动直接进入 `ExternalEditor` 而跳过了默认工作树挂载，退出时补挂载。
    pub(crate) pending_worktree_mount: bool,
    pub(crate) selected_diff_file: Option<PathBuf>,
    pub(crate) inbox_unread_only: bool,
    pub(crate) search: TextField,
    pub(crate) search_open: bool,
    pub(crate) bots_collapsed: bool,
    pub(crate) projects_collapsed: bool,
    pub(crate) collapsed_projects: BTreeSet<PathBuf>,
    pub(crate) nav_tree_prefs_path: Option<PathBuf>,
    pub(crate) nav_tree_prefs: nav_tree_prefs::NavTreePrefs,
    pub(crate) bots: Vec<BotEntry>,
    pub(crate) bot_records: Vec<BotRecord>,
    pub(crate) active_bot_id: Option<String>,
    pub(crate) bot_panel_tab: BotPanelTab,
    pub(crate) bot_right_tab: Option<ShellToolsView>,
    pub(crate) worktree_right_tab: ShellToolsView,
    pub(crate) worktree_agent_tab: bool,
    pub(crate) pending_right_tab_sync: Option<ShellToolsView>,
    pub(crate) bot_schedules_cache: BTreeMap<String, Vec<ScheduleRecord>>,
    pub(crate) bot_panel_scroll: f32,
    pub(crate) bot_panel_focus: Option<String>,
    pub(crate) followed_bot_session: Option<(PathBuf, String, String)>,
    pub(crate) recent_session_tabs: BTreeMap<SessionTabScope, SessionTabId>,
    pub(crate) bot_panel_max_scroll: f32,
    pub(crate) bot_panel_show_done: bool,
    pub(crate) bot_item_inline_action: Option<BotItemInlineAction>,
    pub(crate) home_tree: home_tree::HomeTree,
    pub(crate) bot_file_preview: Option<BotFilePreview>,
    pub(crate) bot_home_files_cache: Vec<BotHomeFileEntry>,
    pub(crate) bot_home_files_cached_for: Option<String>,
    pub(crate) bot_modal: Option<BotModalDraft>,
    pub(crate) bot_menu: Option<(String, (f32, f32))>,
    pub(crate) pending_folder: Option<FolderPurpose>,
    pub(crate) bots_root: Option<PathBuf>,
    pub(crate) bots_repo_url: Option<String>,
    pub(crate) maintenance: winc_ade_runtime::maintenance::Policy,
    pub(crate) bots_auto_sync: bool,
    pub(crate) bot_sync_modal: Option<BotSyncModalDraft>,
    pub(crate) bot_sync_status: Option<String>,
    pub(crate) bot_sync_in_flight: bool,
    pub(crate) bot_sync_phase: BotSyncPhase,
    /// Session-only time of the last successful sync/scan for the current configuration.
    pub(crate) bot_sync_last_success: Option<SystemTime>,
    pub(crate) bot_sync_tx: mpsc::Sender<BotSyncResult>,
    pub(crate) bot_sync_rx: mpsc::Receiver<BotSyncResult>,
    pub(crate) bot_sync_last_started: Option<Instant>,
    pub(crate) bot_sync_dirty: bool,
    pub(crate) bot_sync_timer: mpsc::Sender<Duration>,
    pub(crate) runtime_notices: Vec<String>,
    pub(crate) next_bot_seq: u64,
    pub(crate) wt_input_project: Option<PathBuf>,
    pub(crate) visible_worktrees: BTreeMap<PathBuf, Vec<PathBuf>>,
    pub(crate) expanded_worktrees: BTreeSet<PathBuf>,
    pub(crate) auto_expanded_running: BTreeSet<PathBuf>,
    pub(crate) wt_menu_project: Option<PathBuf>,
    pub(crate) wt_client_picker: Option<(PathBuf, PathBuf)>,
    pub(crate) client_picker_open: bool,
    pub(crate) nav_ratio: Option<f32>,
    pub(crate) right_ratio: Option<f32>,
    pub(crate) review_ratio: Option<f32>,
    pub(crate) saved_agent_tabs: Vec<SavedAgentTab>,
    pub(crate) last_persisted_tabs: Vec<SavedAgentTab>,
    pub(crate) restored_scopes: BTreeSet<AgentScopeKey>,
    pub(crate) seen_live_scopes: BTreeSet<AgentScopeKey>,
    pub(crate) viewed_completions: BTreeMap<(String, String), Instant>,
    pub(crate) viewed_bot_completions: BTreeMap<(String, String), Instant>,
    pub(crate) dragging_divider: Option<DragDivider>,
    pub(crate) hover_divider: Option<DragDivider>,
    pub(crate) focus: FocusTarget,
    pub(crate) composer: TextField,
    pub(crate) wt_branch: TextField,
    pub(crate) ime_preedit: Option<String>,
    pub(crate) pending_remove: Option<PendingWorktreeRemoval>,
    pub(crate) modifiers: ModifiersState,
    pub(crate) hover: (f32, f32),
    pub(crate) scale_factor: f64,
    pub(crate) nav_scroll: f32,
    pub(crate) ledger_path: Option<PathBuf>,
    pub(crate) ledger: Ledger,
    pub(crate) auto_checked: BTreeSet<String>,
    pub(crate) delivery_rx: Option<mpsc::Receiver<(Ledger, String)>>,
    pub(crate) main_scroll: f32,
    pub(crate) diff_scroll: f32,
    pub(crate) nav_max_scroll: f32,
    pub(crate) main_max_scroll: f32,
    pub(crate) diff_max_scroll: f32,
    pub(crate) last_layout: AdeLayout,
    pub(crate) last_hits: Vec<HitRegion>,
    pub(crate) nav_animating: bool,
    pub(crate) last_caption_excludes: Vec<Rect>,
    pub(crate) last_ime_cursor: Option<Rect>,
    pub(crate) last_agent_rect: Option<Rect>,
    pub(crate) last_mode_button: Option<Rect>,
    pub(crate) last_editor_rect: Option<Rect>,
    pub(crate) last_tools_rect: Option<Rect>,
    pub(crate) last_git_branch_rect: Option<Rect>,
    pub(crate) last_proxy_status_rect: Option<Rect>,
    pub(crate) last_quota_anchor_rect: Option<Rect>,
    pub(crate) last_quota_hits: Vec<HitRegion>,
    pub(crate) last_quota_snapshots: Vec<AgentQuotaSnapshot>,
    pub(crate) quota_popover_open: bool,
    pub(crate) agy_quota_cache: Option<AgentQuotaSnapshot>,
    pub(crate) agy_probe_in_flight: bool,
    pub(crate) agy_last_probe_at: Option<Instant>,
    pub(crate) agy_probe_tx: mpsc::Sender<Result<AgentQuotaSnapshot, String>>,
    pub(crate) agy_probe_rx: mpsc::Receiver<Result<AgentQuotaSnapshot, String>>,
    pub(crate) codex_quota_cache: Option<AgentQuotaSnapshot>,
    pub(crate) codex_probe_in_flight: bool,
    pub(crate) codex_last_probe_at: Option<Instant>,
    pub(crate) codex_probe_tx: mpsc::Sender<Result<AgentQuotaSnapshot, String>>,
    pub(crate) codex_probe_rx: mpsc::Receiver<Result<AgentQuotaSnapshot, String>>,
    pub(crate) last_git_panel_cut: f32,
    pub(crate) dispatch_source_tabs: BTreeMap<PathBuf, DispatchSourceTab>,
    /// 待下发给宿主 `winc-app` 创建真实 thread 的派工记录队列。
    pub(crate) pending_dispatches: std::collections::VecDeque<winc_ade_runtime::DispatchRecord>,
    /// 已下发给宿主的派工跟踪状态（`dispatch_id -> DispatchTrack`）。
    pub(crate) active_host_dispatches: BTreeMap<String, DispatchTrack>,
    /// 临时（派工）工作区最近一次用户交互时间（Unix 秒）。
    pub(crate) temp_wt_last_interaction: BTreeMap<PathBuf, u64>,
    /// 上次执行临时工作区超时检查的时间（Unix 秒）。
    pub(crate) temp_wt_last_check_at: u64,
    /// 已尝试自动删除的临时工作区及其上次尝试时间（Unix 秒），避免脏工作区反复触发 Git 报错。
    pub(crate) temp_wt_delete_attempted: BTreeMap<PathBuf, u64>,
    pub(crate) last_frame_bg: cpui_render::Color,
}

#[derive(Debug, Clone)]
pub(crate) struct DispatchTrack {
    pub(crate) last_running: bool,
    pub(crate) last_failed: bool,
    pub(crate) reported_terminal: bool,
    pub(crate) branch: String,
    pub(crate) from_bot: Option<String>,
}


pub(crate) fn resolve_ipc_enabled(pref: bool) -> bool {
    match std::env::var("WINC_ADE_IPC")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("0" | "false" | "off" | "no") => false,
        Some("1" | "true" | "on" | "yes") => true,
        _ => pref,
    }
}


pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub(crate) const AGY_QUOTA_REFRESH_INTERVAL: Duration = Duration::from_secs(300);


impl WincAdeShell {
    /// 创建一个新的 ADE 实例。
    ///
    /// 默认采用单进程模式并自动在同进程内启动回环 IPC 监听（可通过 `ade-state.json` 的
    /// `ui.ipcEnabled`、底部 `IPC` 开关或环境变量 `WINC_ADE_IPC=0/1` 控制）。
    /// 当设置 `WINC_ADE_DAEMON=1` 且存在运行中的独立 `winc-aded` 时，改为连接外部守护进程。
    #[must_use]
    pub fn new(wake: ShellWake) -> Self {
        if let Err(err) = winc_ade_runtime::migrate_legacy_data() {
            eprintln!("krabo: legacy data migration failed: {err}");
        }
        let wake_for_runtime = wake.clone();
        if std::env::var_os("WINC_ADE_DAEMON").is_some_and(|v| v == "1")
            && let Some(discovery) = winc_ade_runtime::resolve_cli_discovery_path()
            && let Ok(runtime) = RuntimeClient::connect_daemon(&discovery, move || {
                wake_for_runtime.wake();
            })
        {
            let mut shell = Self::with_runtime(wake, runtime);
            shell.external_daemon = true;
            return shell;
        }
        let wake_for_runtime = wake.clone();
        let config = RuntimeConfig {
            state_path: ade_state_path(),
            host_managed_dispatch: true,
        };
        let runtime = RuntimeClient::start_in_process(config, move || {
            wake_for_runtime.wake();
        });
        let mut shell = Self::with_runtime(wake, runtime);
        shell.ipc_enabled = resolve_ipc_enabled(shell.snapshot.ui.ipc_enabled);
        if shell.ipc_enabled {
            shell.start_embedded_ipc();
        }
        shell
    }

    /// 使用指定的运行时客户端构建外壳（便于注入自定义传输或测试客户端）。
    #[must_use]
    pub fn with_runtime(wake: ShellWake, runtime: RuntimeClient) -> Self {
        {
            let snapshot = runtime.snapshot();
            let mut shell = Self::with_runtime_snapshot_with_prefs(
                AppWake::Host(wake),
                runtime,
                snapshot,
                nav_tree_prefs::nav_tree_prefs_path(),
            );
            if let Some(path) = delivery_path() {
                match Ledger::load(&path) {
                    Ok(l) => {
                        shell.ledger_path = Some(path);
                        shell.ledger = l;
                    }
                    Err(e) => shell.runtime_notices.push(e),
                }
            }
            shell
        }
    }

    #[cfg(test)]
    pub(crate) fn with_runtime_snapshot(
        wake: AppWake,
        runtime: RuntimeClient,
        snapshot: RuntimeSnapshot,
    ) -> Self {
        Self::with_runtime_snapshot_with_prefs(wake, runtime, snapshot, None)
    }

    pub(crate) fn with_runtime_snapshot_with_prefs(
        wake: AppWake,
        mut runtime: RuntimeClient,
        snapshot: RuntimeSnapshot,
        nav_tree_prefs_path: Option<PathBuf>,
    ) -> Self {
        let nav_tree_prefs = nav_tree_prefs_path
            .as_deref()
            .map(nav_tree_prefs::NavTreePrefs::load)
            .unwrap_or_default();
        let selected_project = snapshot
            .ui
            .selected_project
            .clone()
            .filter(|p| snapshot.projects.iter().any(|proj| &proj.root == p))
            .or_else(|| snapshot.projects.first().map(|p| p.root.clone()));
        let selected_worktree = snapshot
            .ui
            .selected_worktree
            .clone()
            .or_else(|| selected_project.clone());
        let visible_worktrees: BTreeMap<PathBuf, Vec<PathBuf>> = snapshot.visible_worktrees.clone();
        let nav_ratio = snapshot
            .ui
            .nav_ratio
            .map(|r| r.clamp(MIN_PANE_RATIO, MAX_PANE_RATIO));
        let right_ratio = snapshot
            .ui
            .right_ratio
            .map(|r| r.clamp(MIN_PANE_RATIO, MAX_PANE_RATIO));
        let diff_open = snapshot.ui.diff_open;
        let ipc_enabled = snapshot.ui.ipc_enabled;
        let mut saved_agent_tabs = snapshot.agent_tabs.clone();
        let last_persisted_tabs = saved_agent_tabs.clone();
        let configured_bots_root = snapshot.ui.bots_root.clone();
        let bots_root = resolve_bots_root(configured_bots_root.as_deref());
        // Do not populate an empty clone destination before the background bind.
        let (bot_records, mut startup_notices) = if snapshot.ui.bots_repo_url.is_some() {
            (
                merge_discovered_bots(&snapshot.bots, &discover_bots_in_root(&bots_root)),
                Vec::new(),
            )
        } else {
            sync_bot_records_from_root(&bots_root, &snapshot.bots)
        };
        if bot_records != snapshot.bots
            && let Err(err) = runtime.send(RuntimeCommand::SaveBots(bot_records.clone()))
        {
            startup_notices.push(err.to_string());
        }
        // 旧版仅能从专属 Home 目录识别 Bot，外部工作区可能由多个 Bot 和普通线程共用。
        for bot in &bot_records {
            if bot.workspace_dir.is_none() {
                let home = BotHomePaths::from_record(&bots_root, bot).home_dir;
                for tab in &mut saved_agent_tabs {
                    if tab.bot_id.is_none() && tab.worktree == home {
                        tab.bot_id = Some(bot.id.clone());
                    }
                }
            }
        }
        let bots = bot_records
            .iter()
            .map(|rec| {
                let collapsed = nav_tree_prefs
                    .bot_collapsed(&rec.id)
                    .unwrap_or(nav_tree_prefs::DEFAULT_BOT_COLLAPSED);
                bot_entry_from_record_with_collapsed(rec, collapsed)
            })
            .collect();
        let next_bot_seq = bot_records
            .iter()
            .filter_map(|b| b.id.strip_prefix("bot-")?.parse::<u64>().ok())
            .max()
            .unwrap_or(0)
            + 1;
        let (agy_probe_tx, agy_probe_rx) = mpsc::channel();
        let (codex_probe_tx, codex_probe_rx) = mpsc::channel();
        let (bot_sync_tx, bot_sync_rx) = mpsc::channel();
        // A single cancellable timer per shell; dropping the sender ends its worker.
        let (bot_sync_timer, timer_rx) = mpsc::channel();
        let timer_wake = wake.clone();
        let timer_error = std::thread::Builder::new()
            .name("bot-sync-timer".into())
            .spawn(move || {
                let mut delay = Duration::from_secs(300);
                loop {
                    match timer_rx.recv_timeout(delay) {
                        Ok(next) => delay = next,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            timer_wake.wake();
                            delay = Duration::from_secs(300);
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })
            .err();
        if let Some(error) = timer_error {
            startup_notices.push(t!("ade-sync-timer-failed", err = error.to_string()));
        }
        let bots_repo_url = snapshot
            .ui
            .bots_repo_url
            .clone()
            .filter(|url| !url.trim().is_empty());
        let maintenance = snapshot.ui.maintenance.clone();
        let bots_auto_sync = snapshot.ui.bots_auto_sync;
        let initial_expanded_worktrees = nav_tree_prefs.initial_expanded_worktrees();
        let active_bot_id = None;
        let mut shell = Self {
            wake,
            runtime,
            snapshot,
            view: MainView::Session,
            backend: Backend::Codex,
            selected_project,
            selected_worktree,
            diff_open,
            ipc_enabled,
            external_daemon: false,
            embedded_ipc: None,
            right_mode: RightPaneMode::Tools,
            external_workspace: None,
            mode_before_external: None,
            pending_worktree_mount: false,
            selected_diff_file: None,
            inbox_unread_only: false,
            search: TextField::default(),
            search_open: false,
            bots_collapsed: nav_tree_prefs.bots_collapsed(),
            projects_collapsed: nav_tree_prefs.projects_collapsed(),
            collapsed_projects: nav_tree_prefs.initial_collapsed_projects(),
            nav_tree_prefs_path,
            nav_tree_prefs,
            bots,
            bot_records,
            active_bot_id,
            bot_panel_tab: BotPanelTab::Overview,
            bot_right_tab: None,
            worktree_right_tab: ShellToolsView::Files,
            worktree_agent_tab: false,
            pending_right_tab_sync: None,
            bot_schedules_cache: BTreeMap::new(),
            bot_panel_scroll: 0.0,
            bot_panel_focus: None,
            followed_bot_session: None,
            recent_session_tabs: BTreeMap::new(),
            bot_panel_max_scroll: 0.0,
            bot_panel_show_done: false,
            bot_item_inline_action: None,
            home_tree: Default::default(),
            bot_file_preview: None,
            bot_home_files_cache: Vec::new(),
            bot_home_files_cached_for: None,
            bot_modal: None,
            bot_menu: None,
            pending_folder: None,
            bots_root: configured_bots_root,
            bots_repo_url,
            maintenance,
            bots_auto_sync,
            bot_sync_modal: None,
            bot_sync_status: None,
            bot_sync_in_flight: false,
            bot_sync_phase: BotSyncPhase::Idle,
            bot_sync_last_success: None,
            bot_sync_tx,
            bot_sync_rx,
            bot_sync_last_started: None,
            bot_sync_dirty: false,
            bot_sync_timer,
            runtime_notices: startup_notices,
            next_bot_seq,
            wt_input_project: None,
            visible_worktrees,
            expanded_worktrees: initial_expanded_worktrees,
            auto_expanded_running: BTreeSet::new(),
            wt_menu_project: None,
            wt_client_picker: None,
            client_picker_open: false,
            nav_ratio,
            right_ratio,
            review_ratio: None,
            saved_agent_tabs,
            last_persisted_tabs,
            restored_scopes: BTreeSet::new(),
            seen_live_scopes: BTreeSet::new(),
            viewed_completions: BTreeMap::new(),
            viewed_bot_completions: BTreeMap::new(),
            dragging_divider: None,
            hover_divider: None,
            focus: FocusTarget::None,
            composer: TextField::multiline(),
            wt_branch: TextField::default(),
            ime_preedit: None,
            pending_remove: None,
            modifiers: ModifiersState::default(),
            hover: (-1.0, -1.0),
            scale_factor: 1.0,
            nav_scroll: 0.0,
            ledger_path: None,
            ledger: Ledger::default(),
            auto_checked: BTreeSet::new(),
            delivery_rx: None,
            main_scroll: 0.0,
            diff_scroll: 0.0,
            nav_max_scroll: 0.0,
            main_max_scroll: 0.0,
            diff_max_scroll: 0.0,
            last_layout: AdeLayout::compute(Rect::new(0.0, 0.0, 1200.0, 760.0), true),
            last_hits: Vec::new(),
            nav_animating: false,
            last_caption_excludes: Vec::new(),
            last_ime_cursor: None,
            last_agent_rect: None,
            last_mode_button: None,
            last_editor_rect: None,
            last_tools_rect: None,
            last_git_branch_rect: None,
            last_proxy_status_rect: None,
            last_quota_anchor_rect: None,
            last_quota_hits: Vec::new(),
            last_quota_snapshots: Vec::new(),
            quota_popover_open: false,
            agy_quota_cache: None,
            agy_probe_in_flight: false,
            agy_last_probe_at: None,
            agy_probe_tx,
            agy_probe_rx,
            codex_quota_cache: None,
            codex_probe_in_flight: false,
            codex_last_probe_at: None,
            codex_probe_tx,
            codex_probe_rx,
            last_git_panel_cut: 0.0,
            dispatch_source_tabs: BTreeMap::new(),
            pending_dispatches: std::collections::VecDeque::new(),
            active_host_dispatches: BTreeMap::new(),
            temp_wt_last_interaction: BTreeMap::new(),
            temp_wt_last_check_at: 0,
            temp_wt_delete_attempted: BTreeMap::new(),
            last_frame_bg: cpui_render::Color::hex(0x161616),
        };
        shell.reload_all_bot_schedules();
        shell.request_schedule_reload();
        shell
    }

    /// 返回内部无界面运行时客户端是否已就绪。
    #[must_use]
    pub const fn runtime_ready(&self) -> bool {
        self.runtime.is_initialized()
    }

    /// 返回最近一次从运行时拉取的只读快照。
    #[must_use]
    pub const fn snapshot(&self) -> &RuntimeSnapshot {
        &self.snapshot
    }

    /// 触发一次异步唤醒（供后续交互层主动刷新使用）。
    pub fn request_wake(&self) {
        self.wake.wake();
    }

    pub(crate) fn send_cmd(&mut self, cmd: RuntimeCommand, ctx: &mut HostContext<'_>) {
        if let Err(err) = self.runtime.send(cmd) {
            ctx.actions.notices.push(err.to_string());
        }
    }

    pub(crate) fn start_embedded_ipc(&mut self) {
        if self.external_daemon || self.embedded_ipc.is_some() {
            return;
        }
        match self.runtime.start_embedded_ipc(default_discovery_path()) {
            Ok(handle) => self.embedded_ipc = Some(handle),
            Err(err) => {
                eprintln!("winc-ade: failed to start embedded IPC listener: {err}");
            }
        }
    }

    // Keep picker dispatch independent of HostContext so cancellation and late replies are testable.

    pub(crate) fn current_ui_prefs(&self) -> UiPreferences {
        UiPreferences {
            selected_project: self.selected_project.clone(),
            selected_worktree: self.selected_worktree.clone(),
            nav_ratio: self.nav_ratio,
            right_ratio: self.right_ratio,
            diff_open: self.diff_open,
            ipc_enabled: self.ipc_enabled,
            bots_root: self.bots_root.clone(),
            bots_repo_url: self.bots_repo_url.clone(),
            maintenance: self.maintenance.clone(),
            bots_auto_sync: self.bots_auto_sync,
        }
    }

    pub(crate) fn sync_layout_rects(&mut self) {
        let layout = AdeLayout::compute_with_bottom_cut(
            self.last_layout.bounds,
            self.diff_open,
            self.right_mode,
            self.nav_ratio,
            self.right_ratio,
            self.review_ratio,
            self.last_git_panel_cut,
        );
        self.last_layout = layout;
        self.last_agent_rect = (layout.main_visible
            && self.view == MainView::Session
            && self.selected_worktree.is_some())
        .then(|| draw::agent_body_rect(layout.main));
        self.last_editor_rect = layout.review.map(|rev| {
            let hh = 30.0_f32.min(rev.h);
            Rect::new(
                rev.x + 4.0,
                rev.y + hh,
                (rev.w - 6.0).max(0.0),
                (rev.h - hh - 2.0).max(0.0),
            )
        });
        self.last_tools_rect = layout.diff.map(|tr| {
            Rect::new(
                tr.x + 4.0,
                tr.y + 2.0,
                (tr.w - 6.0).max(0.0),
                (tr.h - 4.0).max(0.0),
            )
        });
    }

    pub(crate) fn active_bots_root(&self) -> PathBuf {
        resolve_bots_root(self.bots_root.as_deref())
    }

    pub(crate) fn save_nav_tree_prefs(&self, ctx: &mut HostContext<'_>) {
        if let Some(path) = &self.nav_tree_prefs_path
            && let Err(err) = self.nav_tree_prefs.save(path)
        {
            eprintln!(
                "winc-ade: failed to save nav tree prefs {}: {err}",
                path.display()
            );
            ctx.actions
                .notices
                .push(t!("ade-tree-prefs-save-failed", err = err.to_string()));
        }
    }


    pub(crate) fn save_ui_prefs(&mut self) {
        let prefs = self.current_ui_prefs();
        self.snapshot.ui = prefs.clone();
        let _ = self.runtime.send(RuntimeCommand::SaveUiPreferences(prefs));
    }

    pub(crate) fn save_agent_tabs_if_dirty(&mut self) {
        if self.saved_agent_tabs != self.last_persisted_tabs {
            self.last_persisted_tabs = self.saved_agent_tabs.clone();
            let _ = self
                .runtime
                .send(RuntimeCommand::SaveAgentTabs(self.saved_agent_tabs.clone()));
        }
    }

}
