//! Winc ADE 桌面外壳实现。
//!
//! 阶段 II 在 `winc-ade-app` 中提供原生可交互工作台：顶部操作栏（后端切换、添加项目、
//! 新建会话、Diff 抽屉开关、独立基础设置）、左侧固定导航（收件箱、项目与 Worktree、
//! 会话列表）、中间主区（会话对话与内联审批/提问/输入区，或收件箱视图）以及右侧可折叠
//! 只读 Diff 抽屉。

pub mod avatars;
pub mod draw;
mod home_tree;
pub use home_tree::HomeAction;
pub mod layout;
mod nav_tree_prefs;
mod schedules;
use winc_ade_runtime::BotItemKind;
use winc_ade_runtime::delivery::{Ledger, Ticket};
mod bootstrap;
mod bot_data;
mod external_workspace;
#[cfg(test)]
mod tests;
mod worktrees;

pub use bootstrap::{
    APP_TITLE, APP_USER_MODEL_ID, INSTANCE_NAME, KRABO_APP_TITLE, KRABO_INSTANCE_NAME,
    shell_factory, shell_options,
};
use bootstrap::*;
pub use bot_data::{
    BOT_FILE_PREVIEW_MAX_BYTES, BotFilePreview, BotHomeFileEntry, BotHomeFileGroup, BotItemGroups,
    BotItemInlineAction, collect_bot_home_files, count_open_items_by_bot, partition_bot_dispatches,
    partition_bot_items, read_bot_file_preview,
};
use bot_data::*;
pub use external_workspace::{ExternalWorkspace, external_paths_equal};
use worktrees::*;


use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cpui_render::{Frame, Rect};
use winc_ade_runtime::{
    AgentQuotaSnapshot, Backend, BotHomePaths, BotItemRecord, BotItemStatus, BotRecord,
    BotSyncError, BotSyncOutcome, DispatchRecord, DispatchRequest, DispatchStatus,
    ElicitationResponse, EmbeddedIpcHandle, PermissionMode, QuotaBucket, RuntimeClient,
    RuntimeCommand, RuntimeConfig, RuntimeEvent, RuntimeSnapshot, SavedAgentTab, ScheduleRecord,
    SessionRecord, UiPreferences, WorktreeRecord, ade_state_path, backend_from_key,
    build_bot_context_with_workspaces, default_discovery_path, discover_bots_in_root,
    ensure_bot_home, ensure_bots_root_gitignore, format_window_label, merge_discovered_bots,
    normalize_repo_url, probe_agy_quota, probe_codex_quota, resolve_bots_root, sync_bots_repo,
};
use winc_app::shell::{
    EventFlow, FrameMeta, HostContext, ShellAgentAction, ShellAgentSession, ShellExternalAction,
    ShellFactory, ShellFileOpenSource, ShellHost, ShellOptions, ShellSavedTab, ShellToolsView,
    ShellWake,
};
use winc_app::ui_kit::{TextField, Unit};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::CursorIcon;

use crate::draw::{
    BotEntry, BotMenuState, BotModalState, BotPanelState, DrawState, PendingWorktreeRemoval,
};
use crate::layout::{
    AdeLayout, BotPanelTab, DIFF_MAX_WIDTH, DIFF_MIN_WIDTH, DRAG_STRIP_HEIGHT, DragDivider,
    FocusTarget, HitRegion, HitTarget, MAX_PANE_RATIO, MIN_PANE_RATIO, MainView, NAV_MAX_WIDTH,
    NAV_MIN_WIDTH, RightPaneMode,
};


/// Outcome of the latest sync or scan that belongs to the current saved configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BotSyncPhase {
    Idle,
    Succeeded,
    Failed,
}

fn format_sync_age(at: SystemTime, now: SystemTime) -> String {
    let secs = now.duration_since(at).map_or(0, |d| d.as_secs());
    if secs < 60 {
        "刚刚".to_owned()
    } else if secs < 3600 {
        format!("{} 分钟前", secs / 60)
    } else {
        format!("{} 小时前", secs / 3600)
    }
}

#[derive(Default)]
struct Panel {
    open: bool,
    index: usize,
    policy: winc_ade_runtime::maintenance::Policy,
    preview: Option<Vec<(String, Vec<winc_ade_runtime::maintenance::Candidate>)>>,
    note: String,
}
struct BotSyncModalDraft {
    panel: Panel,
    url: TextField,
    root: Option<PathBuf>,
    auto_sync: bool,
    error: Option<String>,
}

impl BotSyncModalDraft {
    fn validated_url(&self) -> Result<Option<String>, String> {
        if self.url.text().trim().is_empty() {
            return Ok(None);
        }
        normalize_repo_url(self.url.text())
            .map(Some)
            .ok_or_else(|| {
                "仓库地址无效，请使用不含凭据、查询参数或片段的 https://、git@ 或 file:// 地址"
                    .to_owned()
            })
    }
}

fn format_bot_sync_error(err: &BotSyncError) -> String {
    match err {
        BotSyncError::InvalidUrl(_) => "仓库地址无效，请检查 Git 仓库地址格式".to_owned(),
        BotSyncError::DirectoryNotEmptyNotRepo => {
            "本地目录非空且不是 Git 仓库，请选择空目录或手动初始化仓库".to_owned()
        }
        BotSyncError::RemoteMismatch { current, expected } => {
            format!(
                "仓库绑定不一致：当前 origin 为 {current}，配置为 {expected}。请检查目录或仓库地址"
            )
        }
        BotSyncError::SensitiveContent { path, reason } => {
            format!("检测到敏感内容，已停止推送：{path}（{reason}）。请移除敏感信息后重试")
        }
        BotSyncError::Conflict(detail) => {
            format!("同步发生冲突，请在本地仓库手动解决后重试：{detail}")
        }
        BotSyncError::GitFailed { op, detail } => {
            format!("Git 同步失败（{op}）：{detail}。请检查 Git、网络和系统凭据配置")
        }
    }
}

struct BotModalDraft {
    editing_bot_id: Option<String>,
    name: TextField,
    avatar: Option<String>,
    color: Option<u8>,
    backend: Backend,
    prompt: TextField,
    workspace_dir: Option<PathBuf>,
    memory_enabled: bool,
}


/// ADE 主窗口外壳状态。
pub struct WincAdeShell {
    wake: AppWake,
    runtime: RuntimeClient,
    snapshot: RuntimeSnapshot,
    view: MainView,
    backend: Backend,
    selected_project: Option<PathBuf>,
    selected_worktree: Option<PathBuf>,
    diff_open: bool,
    ipc_enabled: bool,
    external_daemon: bool,
    embedded_ipc: Option<EmbeddedIpcHandle>,
    right_mode: RightPaneMode,
    /// 外部文件临时项目工作区（仅在有外部文件打开期间存在）。
    external_workspace: Option<ExternalWorkspace>,
    /// 进入 `ExternalEditor` 前的右边栏模式，退出后恢复。
    mode_before_external: Option<RightPaneMode>,
    /// 启动直接进入 `ExternalEditor` 而跳过了默认工作树挂载，退出时补挂载。
    pending_worktree_mount: bool,
    selected_diff_file: Option<PathBuf>,
    inbox_unread_only: bool,
    search: TextField,
    search_open: bool,
    bots_collapsed: bool,
    projects_collapsed: bool,
    collapsed_projects: BTreeSet<PathBuf>,
    nav_tree_prefs_path: Option<PathBuf>,
    nav_tree_prefs: nav_tree_prefs::NavTreePrefs,
    bots: Vec<BotEntry>,
    bot_records: Vec<BotRecord>,
    active_bot_id: Option<String>,
    bot_panel_tab: BotPanelTab,
    bot_right_tab: Option<ShellToolsView>,
    worktree_right_tab: ShellToolsView,
    worktree_agent_tab: bool,
    pending_right_tab_sync: Option<ShellToolsView>,
    bot_schedules_cache: BTreeMap<String, Vec<ScheduleRecord>>,
    bot_panel_scroll: f32,
    bot_panel_focus: Option<String>,
    followed_bot_session: Option<(PathBuf, String, String)>,
    recent_session_tabs: BTreeMap<SessionTabScope, SessionTabId>,
    bot_panel_max_scroll: f32,
    bot_panel_show_done: bool,
    bot_item_inline_action: Option<BotItemInlineAction>,
    home_tree: home_tree::HomeTree,
    bot_file_preview: Option<BotFilePreview>,
    bot_home_files_cache: Vec<BotHomeFileEntry>,
    bot_home_files_cached_for: Option<String>,
    bot_modal: Option<BotModalDraft>,
    bot_menu: Option<(String, (f32, f32))>,
    pending_folder: Option<FolderPurpose>,
    bots_root: Option<PathBuf>,
    bots_repo_url: Option<String>,
    maintenance: winc_ade_runtime::maintenance::Policy,
    bots_auto_sync: bool,
    bot_sync_modal: Option<BotSyncModalDraft>,
    bot_sync_status: Option<String>,
    bot_sync_in_flight: bool,
    bot_sync_phase: BotSyncPhase,
    /// Session-only time of the last successful sync/scan for the current configuration.
    bot_sync_last_success: Option<SystemTime>,
    bot_sync_tx: mpsc::Sender<BotSyncResult>,
    bot_sync_rx: mpsc::Receiver<BotSyncResult>,
    bot_sync_last_started: Option<Instant>,
    bot_sync_dirty: bool,
    bot_sync_timer: mpsc::Sender<Duration>,
    runtime_notices: Vec<String>,
    next_bot_seq: u64,
    wt_input_project: Option<PathBuf>,
    visible_worktrees: BTreeMap<PathBuf, Vec<PathBuf>>,
    expanded_worktrees: BTreeSet<PathBuf>,
    auto_expanded_running: BTreeSet<PathBuf>,
    wt_menu_project: Option<PathBuf>,
    wt_client_picker: Option<(PathBuf, PathBuf)>,
    client_picker_open: bool,
    nav_ratio: Option<f32>,
    right_ratio: Option<f32>,
    review_ratio: Option<f32>,
    saved_agent_tabs: Vec<SavedAgentTab>,
    last_persisted_tabs: Vec<SavedAgentTab>,
    restored_scopes: BTreeSet<AgentScopeKey>,
    seen_live_scopes: BTreeSet<AgentScopeKey>,
    viewed_completions: BTreeMap<(String, String), Instant>,
    viewed_bot_completions: BTreeMap<(String, String), Instant>,
    dragging_divider: Option<DragDivider>,
    hover_divider: Option<DragDivider>,
    focus: FocusTarget,
    composer: TextField,
    wt_branch: TextField,
    ime_preedit: Option<String>,
    pending_remove: Option<PendingWorktreeRemoval>,
    modifiers: ModifiersState,
    hover: (f32, f32),
    scale_factor: f64,
    nav_scroll: f32,
    ledger_path: Option<PathBuf>,
    ledger: Ledger,
    auto_checked: BTreeSet<String>,
    delivery_rx: Option<mpsc::Receiver<(Ledger, String)>>,
    main_scroll: f32,
    diff_scroll: f32,
    nav_max_scroll: f32,
    main_max_scroll: f32,
    diff_max_scroll: f32,
    last_layout: AdeLayout,
    last_hits: Vec<HitRegion>,
    nav_animating: bool,
    last_caption_excludes: Vec<Rect>,
    last_ime_cursor: Option<Rect>,
    last_agent_rect: Option<Rect>,
    last_mode_button: Option<Rect>,
    last_editor_rect: Option<Rect>,
    last_tools_rect: Option<Rect>,
    last_git_branch_rect: Option<Rect>,
    last_proxy_status_rect: Option<Rect>,
    last_quota_anchor_rect: Option<Rect>,
    last_quota_hits: Vec<HitRegion>,
    last_quota_snapshots: Vec<AgentQuotaSnapshot>,
    quota_popover_open: bool,
    agy_quota_cache: Option<AgentQuotaSnapshot>,
    agy_probe_in_flight: bool,
    agy_last_probe_at: Option<Instant>,
    agy_probe_tx: mpsc::Sender<Result<AgentQuotaSnapshot, String>>,
    agy_probe_rx: mpsc::Receiver<Result<AgentQuotaSnapshot, String>>,
    codex_quota_cache: Option<AgentQuotaSnapshot>,
    codex_probe_in_flight: bool,
    codex_last_probe_at: Option<Instant>,
    codex_probe_tx: mpsc::Sender<Result<AgentQuotaSnapshot, String>>,
    codex_probe_rx: mpsc::Receiver<Result<AgentQuotaSnapshot, String>>,
    last_git_panel_cut: f32,
    dispatch_source_tabs: BTreeMap<PathBuf, DispatchSourceTab>,
    /// 待下发给宿主 `winc-app` 创建真实 thread 的派工记录队列。
    pending_dispatches: std::collections::VecDeque<winc_ade_runtime::DispatchRecord>,
    /// 已下发给宿主的派工跟踪状态（`dispatch_id -> DispatchTrack`）。
    active_host_dispatches: BTreeMap<String, DispatchTrack>,
    /// 临时（派工）工作区最近一次用户交互时间（Unix 秒）。
    temp_wt_last_interaction: BTreeMap<PathBuf, u64>,
    /// 上次执行临时工作区超时检查的时间（Unix 秒）。
    temp_wt_last_check_at: u64,
    /// 已尝试自动删除的临时工作区及其上次尝试时间（Unix 秒），避免脏工作区反复触发 Git 报错。
    temp_wt_delete_attempted: BTreeMap<PathBuf, u64>,
    last_frame_bg: cpui_render::Color,
}

#[derive(Debug, Clone)]
struct DispatchTrack {
    last_running: bool,
    last_failed: bool,
    reported_terminal: bool,
    branch: String,
    from_bot: Option<String>,
}

fn resolve_ipc_enabled(pref: bool) -> bool {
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
    fn with_runtime_snapshot(
        wake: AppWake,
        runtime: RuntimeClient,
        snapshot: RuntimeSnapshot,
    ) -> Self {
        Self::with_runtime_snapshot_with_prefs(wake, runtime, snapshot, None)
    }

    fn with_runtime_snapshot_with_prefs(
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
            startup_notices.push(format!("无法启动 Bot 自动同步定时器：{error}"));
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

    fn send_cmd(&mut self, cmd: RuntimeCommand, ctx: &mut HostContext<'_>) {
        if let Err(err) = self.runtime.send(cmd) {
            ctx.actions.notices.push(err.to_string());
        }
    }

    fn start_embedded_ipc(&mut self) {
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
    fn accept_bots_folder(&mut self, path: Option<&Path>) -> bool {
        if !matches!(self.pending_folder, Some(FolderPurpose::BotsRoot)) {
            return false;
        }
        self.pending_folder = None;
        if let (Some(draft), Some(path)) = (self.bot_sync_modal.as_mut(), path) {
            draft.root = Some(path.to_owned());
        }
        true
    }

    fn save_bot_sync_modal(&mut self) {
        if self.bot_sync_in_flight {
            return;
        }
        let Some(draft) = self.bot_sync_modal.as_mut() else {
            return;
        };
        let url = match draft.validated_url() {
            Ok(url) => url,
            Err(error) => {
                draft.error = Some(error);
                return;
            }
        };
        let new_root = draft.root.clone();
        let new_auto = draft.auto_sync;
        self.maintenance = draft.panel.policy.clone();
        if self.bots_root != new_root || self.bots_repo_url != url {
            // A different repository or directory must not inherit the previous success time.
            self.bot_sync_phase = BotSyncPhase::Idle;
            self.bot_sync_last_success = None;
            self.bot_sync_status = None;
        }
        self.bots_root = new_root;
        self.bots_repo_url = url;
        self.bots_auto_sync = new_auto;
        self.save_ui_prefs();
        self.bot_sync_modal = None;
        self.pending_folder = None;
        self.focus = FocusTarget::None;
        self.ime_preedit = None;
        if self.bots_repo_url.is_some() {
            self.start_bot_sync();
        } else {
            self.scan_local_bots_root();
            self.bot_sync_status = Some("本地共享目录模式".to_owned());
        }
    }

    /// Rescan the local shared directory and record it as the latest successful scan.
    fn scan_local_bots_root(&mut self) {
        self.sync_bots_from_root(true);
        self.bot_sync_phase = BotSyncPhase::Succeeded;
        self.bot_sync_last_success = Some(SystemTime::now());
        self.bot_sync_status = Some("已扫描本地共享目录".to_owned());
    }

    fn maintenance_label(&self, bot: Option<&BotRecord>) -> String {
        self.snapshot
            .schedule_history
            .iter()
            .filter(|r| {
                bot.is_some_and(|b| b.id == r.bot_id) && r.schedule_id.starts_with("@memory-")
            })
            .max_by_key(|r| r.started_at)
            .map(|r| {
                format!(
                    "上次梳理 · {} {}",
                    winc_ade_runtime::maintenance::local_time(r.started_at),
                    if r.error_code.as_deref() == Some("memory_prepare") {
                        r.summary.as_deref().unwrap_or("准备失败，可重试")
                    } else {
                        r.status.as_key()
                    }
                )
            })
            .unwrap_or_else(|| "暂无梳理记录".into())
    }
    fn cleanup_label(&self, bot: Option<&BotRecord>) -> String {
        let Some(bot) = bot else { return String::new() };
        let paths = BotHomePaths::from_record(&self.active_bots_root(), bot);
        let result = winc_ade_runtime::maintenance::last_cleanup(&paths.home_dir);
        if result.is_empty() {
            "暂无清理记录".into()
        } else {
            format!("上次清理 · {result}")
        }
    }

    fn bot_sync_view_text(&self) -> (String, String, String, &'static str) {
        let repo = self.bots_repo_url.is_some();
        let policy = match (repo, self.bots_auto_sync) {
            (false, _) => "本地共享目录模式（不同步仓库）",
            (true, true) => "自动同步已开启：启动及每 5 分钟拉取，本地修改后自动提交推送",
            (true, false) => "自动同步已关闭：仅手动同步，不自动提交推送",
        };
        let phase = match (self.bot_sync_in_flight, self.bot_sync_phase, repo) {
            (true, _, _) => "同步中...",
            (false, BotSyncPhase::Succeeded, true) => "同步完成",
            (false, BotSyncPhase::Succeeded, false) => "扫描完成",
            (false, BotSyncPhase::Failed, _) => "同步失败",
            (false, BotSyncPhase::Idle, true) => "尚未同步",
            (false, BotSyncPhase::Idle, false) => "尚未扫描",
        };
        let last = match self.bot_sync_last_success {
            Some(at) => format_sync_age(at, SystemTime::now()),
            None if repo => "尚未同步".to_owned(),
            None => "尚未扫描".to_owned(),
        };
        let label = if repo { "立即同步" } else { "立即扫描" };
        (policy.to_owned(), phase.to_owned(), last, label)
    }

    fn start_bot_sync(&mut self) {
        if self.bot_sync_in_flight {
            return;
        }
        let Some(url) = self.bots_repo_url.clone() else {
            return;
        };
        let root = self.active_bots_root();
        let auto_push = self.bots_auto_sync;
        let tx = self.bot_sync_tx.clone();
        let wake = self.wake.clone();
        self.bot_sync_in_flight = true;
        self.bot_sync_dirty = false;
        self.bot_sync_last_started = Some(Instant::now());
        self.bot_sync_status = Some("同步中...".to_owned());
        let spawned = std::thread::Builder::new()
            .name("bot-github-sync".into())
            .spawn(move || {
                let result =
                    std::panic::catch_unwind(|| sync_bots_repo(&root, &url, auto_push, None))
                        .unwrap_or_else(|_| {
                            Err(BotSyncError::GitFailed {
                                op: "sync",
                                detail: "后台同步线程异常退出".into(),
                            })
                        });
                let _ = tx.send(BotSyncResult { root, url, result });
                wake.wake();
            });
        if let Err(error) = spawned {
            self.bot_sync_in_flight = false;
            self.bot_sync_phase = BotSyncPhase::Failed;
            let message = format!("无法启动 Bot 后台同步：{error}");
            self.bot_sync_status = Some(message.clone());
            self.runtime_notices.push(message);
        }
    }

    fn maybe_auto_sync_bots(&mut self) {
        if !self.bots_auto_sync || !self.runtime_ready() || self.bot_sync_in_flight {
            return;
        }
        let interval = if self.bot_sync_dirty { 5 } else { 300 };
        if self
            .bot_sync_last_started
            .is_none_or(|last| last.elapsed() >= Duration::from_secs(interval))
        {
            self.start_bot_sync();
        }
    }

    fn drain_bot_sync(&mut self) -> bool {
        let mut changed = false;
        while let Ok(completed) = self.bot_sync_rx.try_recv() {
            changed = true;
            self.bot_sync_in_flight = false;
            if self.bot_sync_dirty {
                let _ = self.bot_sync_timer.send(Duration::from_secs(5));
            }
            let current = completed.root == self.active_bots_root()
                && self.bots_repo_url.as_deref() == Some(completed.url.as_str());
            if !current {
                // Results for a previous repository/directory must not look like the new one succeeded.
                let message = "已忽略旧配置的 Bot 同步结果".to_owned();
                self.bot_sync_status = Some(message.clone());
                self.runtime_notices.push(message);
                continue;
            }
            self.bot_sync_phase = if completed.result.is_ok() {
                self.bot_sync_last_success = Some(SystemTime::now());
                BotSyncPhase::Succeeded
            } else {
                BotSyncPhase::Failed
            };
            let message = match completed.result {
                Ok(outcome) => {
                    self.sync_bots_from_root(false);
                    format!(
                        "Bot 同步完成：{}{}{}{}",
                        if outcome.cloned {
                            "已绑定仓库；"
                        } else {
                            ""
                        },
                        if outcome.pulled { "已拉取；" } else { "" },
                        if outcome.committed {
                            "已提交；"
                        } else {
                            ""
                        },
                        if outcome.pushed {
                            "已推送"
                        } else {
                            "已刷新"
                        }
                    )
                }
                Err(error) => format_bot_sync_error(&error),
            };
            self.bot_sync_status = Some(message.clone());
            self.runtime_notices.push(message);
        }
        changed
    }

    fn current_ui_prefs(&self) -> UiPreferences {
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

    fn sync_layout_rects(&mut self) {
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

    fn active_bots_root(&self) -> PathBuf {
        resolve_bots_root(self.bots_root.as_deref())
    }

    fn save_nav_tree_prefs(&self, ctx: &mut HostContext<'_>) {
        if let Some(path) = &self.nav_tree_prefs_path
            && let Err(err) = self.nav_tree_prefs.save(path)
        {
            eprintln!(
                "winc-ade: failed to save nav tree prefs {}: {err}",
                path.display()
            );
            ctx.actions
                .notices
                .push(format!("导航树偏好保存失败：{err}"));
        }
    }

    fn rebuild_bot_entries(&mut self) {
        let prev_collapsed: BTreeMap<String, bool> = self
            .bots
            .iter()
            .map(|b| (b.id.clone(), b.collapsed))
            .collect();
        self.bots = self
            .bot_records
            .iter()
            .map(|rec| {
                let collapsed = prev_collapsed
                    .get(&rec.id)
                    .copied()
                    .or_else(|| self.nav_tree_prefs.bot_collapsed(&rec.id))
                    .unwrap_or(nav_tree_prefs::DEFAULT_BOT_COLLAPSED);
                bot_entry_from_record_with_collapsed(rec, collapsed)
            })
            .collect();
    }

    fn sync_bots_from_root(&mut self, notify: bool) {
        let root = self.active_bots_root();
        let (records, errors) = sync_bot_records_from_root(&root, &self.bot_records);
        if records != self.bot_records {
            self.bot_records = records;
            self.rebuild_bot_entries();
            self.next_bot_seq = self
                .bot_records
                .iter()
                .filter_map(|b| b.id.strip_prefix("bot-")?.parse::<u64>().ok())
                .max()
                .unwrap_or(0)
                + 1;
            if let Err(err) = self
                .runtime
                .send(RuntimeCommand::SaveBots(self.bot_records.clone()))
            {
                self.runtime_notices.push(err.to_string());
            }
        }
        self.request_schedule_reload();
        self.refresh_bot_home_files_cache();
        self.bot_file_preview = None;
        if notify {
            self.runtime_notices.push(format!(
                "已扫描 Bot 共享目录 {}（{} 个 Bot）",
                root.display(),
                self.bot_records.len()
            ));
        }
        self.runtime_notices.extend(errors);
    }

    fn save_ui_prefs(&mut self) {
        let prefs = self.current_ui_prefs();
        self.snapshot.ui = prefs.clone();
        let _ = self.runtime.send(RuntimeCommand::SaveUiPreferences(prefs));
    }

    fn save_agent_tabs_if_dirty(&mut self) {
        if self.saved_agent_tabs != self.last_persisted_tabs {
            self.last_persisted_tabs = self.saved_agent_tabs.clone();
            let _ = self
                .runtime
                .send(RuntimeCommand::SaveAgentTabs(self.saved_agent_tabs.clone()));
        }
    }

    fn open_or_restore_worktree(&mut self, wt: PathBuf) -> ShellAgentAction {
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
    fn is_bot_home(&self, path: &Path) -> bool {
        let root = self.active_bots_root();
        let canonical =
            |p: &Path| winc_config::files::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let root = canonical(&root);
        canonical(path)
            .ancestors()
            .any(|ancestor| draw::same_path(ancestor, &root))
    }

    fn ordinary_worktree(&self, project: &Path) -> Option<PathBuf> {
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
    fn take_saved_tabs(&mut self, wt: &Path, bot_id: Option<&str>) -> Vec<ShellSavedTab> {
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

    fn agent_tools_mode(&self) -> RightPaneMode {
        if self.active_bot_id.is_some() && self.bot_right_tab.is_none() {
            RightPaneMode::BotPanel
        } else {
            RightPaneMode::Tools
        }
    }

    fn shows_bot_tools(&self) -> bool {
        self.right_mode == RightPaneMode::BotPanel
            || (self.right_mode == RightPaneMode::FullscreenEditor
                && self.agent_tools_mode() == RightPaneMode::BotPanel)
    }

    fn enter_editor_mode(&mut self, ctx: &mut HostContext<'_>, mode: RightPaneMode) {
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
    fn exit_review_or_editor(&mut self, ctx: &mut HostContext<'_>) {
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

    fn remember_foreground_session(&mut self, live: &[ShellAgentSession]) {
        if let Some(session) = live.iter().find(|s| s.active) {
            self.remember_session_tab(
                session.bot_id.as_deref(),
                &session.worktree,
                session.backend_key,
                &session.id,
            );
        }
    }

    fn remember_session_tab(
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

    fn preferred_session_in_scope<'a>(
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

    fn sync_agent_tabs(&mut self, live: &[ShellAgentSession]) {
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

    fn flush_pending_dispatches(&mut self, ctx: &mut HostContext<'_>) {
        if ctx.actions.agent_action.is_some() {
            return;
        }
        let Some(rec) = self.pending_dispatches.pop_front() else {
            return;
        };
        if let Some(bot_id) = rec
            .from_bot
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            && let Some(source) = pick_preferred_session(
                ctx.agent_sessions
                    .iter()
                    .filter(|s| s.bot_id.as_deref() == Some(bot_id)),
            )
        {
            self.dispatch_source_tabs.insert(
                rec.worktree.clone(),
                DispatchSourceTab {
                    bot_id: bot_id.to_owned(),
                    worktree: source.worktree.clone(),
                    backend_key: source.backend_key.to_owned(),
                    session_id: source.id.clone(),
                },
            );
        }
        let dispatch_scope = (rec.worktree.clone(), None);
        let restore = if self.restored_scopes.contains(&dispatch_scope) {
            Vec::new()
        } else {
            self.restored_scopes.insert(dispatch_scope);
            self.saved_agent_tabs
                .iter()
                .filter(|t| t.worktree == rec.worktree && t.bot_id.is_none())
                .map(|t| ShellSavedTab {
                    bot_id: t.bot_id.clone(),
                    backend_key: t.backend.key().to_owned(),
                    session_id: t.session_id.clone(),
                    title: t.title.clone(),
                    active: t.active,
                    order: t.order,
                })
                .collect()
        };
        let label_prefix = rec
            .from_bot
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("派工");
        let title = format!("[{label_prefix}] {}", rec.branch);
        self.active_host_dispatches.insert(
            rec.id.clone(),
            DispatchTrack {
                last_running: false,
                last_failed: false,
                reported_terminal: false,
                branch: rec.branch,
                from_bot: rec.from_bot,
            },
        );
        ctx.actions.agent_action = Some(ShellAgentAction::DispatchSession {
            dispatch_id: rec.id,
            title,
            restore,
            path: rec.worktree,
            backend_key: rec.backend.key().to_owned(),
            brief: rec.brief,
            model: rec.model,
            effort: rec.effort,
            permissions: rec.permissions,
        });
    }

    fn poll_host_dispatches(&mut self, live: &[ShellAgentSession]) {
        poll_host_dispatches_on(&mut self.runtime, &mut self.active_host_dispatches, live);
    }

    fn poll_temp_worktrees(
        &mut self,
        temp_worktrees: &BTreeMap<PathBuf, TempWorktreeMeta>,
        live: &[ShellAgentSession],
        now: u64,
        ctx: &mut HostContext<'_>,
    ) {
        if now.saturating_sub(self.temp_wt_last_check_at) < TEMP_WT_CHECK_INTERVAL_SECS {
            return;
        }
        self.temp_wt_last_check_at = now;
        if temp_worktrees.is_empty() {
            return;
        }
        let actions = evaluate_temp_worktree_actions(
            temp_worktrees,
            &self.snapshot.dispatches,
            &self.snapshot.sessions,
            live,
            &self.visible_worktrees,
            &self.temp_wt_last_interaction,
            &self.temp_wt_delete_attempted,
            self.selected_worktree.as_deref(),
            now,
        );
        for action in actions {
            match action {
                TempWorktreeAction::Hide { repo, worktree } => {
                    if let Some(list) = self.visible_worktrees.get_mut(&repo) {
                        let prev_len = list.len();
                        list.retain(|p| !draw::same_path(p, &worktree));
                        if list.len() != prev_len {
                            self.save_visible_worktrees(&repo);
                            ctx.actions.request_redraw = true;
                        }
                    }
                }
                TempWorktreeAction::Delete { repo, worktree } => {
                    self.temp_wt_delete_attempted.insert(worktree.clone(), now);
                    if let Some(list) = self.visible_worktrees.get_mut(&repo) {
                        let prev_len = list.len();
                        list.retain(|p| !draw::same_path(p, &worktree));
                        if list.len() != prev_len {
                            self.save_visible_worktrees(&repo);
                        }
                    }
                    self.send_cmd(
                        RuntimeCommand::RemoveWorktree {
                            repo,
                            path: worktree,
                            force: false,
                        },
                        ctx,
                    );
                }
            }
        }
    }

    fn build_display_sessions(&self, live: &[ShellAgentSession]) -> Vec<ShellAgentSession> {
        merge_display_sessions(live, &self.saved_agent_tabs, &self.seen_live_scopes)
    }

    fn save_visible_worktrees(&mut self, repo: &PathBuf) {
        let paths: Vec<PathBuf> = self
            .visible_worktrees
            .get(repo)
            .cloned()
            .unwrap_or_default();
        let _ = self.runtime.send(RuntimeCommand::SetVisibleWorktrees {
            repo: repo.clone(),
            paths,
        });
    }

    fn ensure_visible_worktree(&mut self, repo: &Path, path: &Path) {
        let list = self
            .visible_worktrees
            .entry(repo.to_path_buf())
            .or_default();
        if !list.iter().any(|p| draw::same_path(p, path)) {
            list.push(path.to_path_buf());
        }
    }

    fn pump_runtime(&mut self, ctx: &mut HostContext<'_>) -> (bool, Vec<String>) {
        if let Some(rx) = &self.delivery_rx {
            match rx.try_recv() {
                Ok((l, msg)) => {
                    for (id, progress) in &l.entries {
                        if !progress.error.is_empty()
                            && self
                                .ledger
                                .entries
                                .get(id)
                                .is_none_or(|old| old.error.is_empty())
                            && let Some(i) = self
                                .snapshot
                                .items
                                .iter()
                                .find(|i| i.id == *id && i.kind == BotItemKind::Merge)
                        {
                            if let Err(e) = self.runtime.send(RuntimeCommand::CreateBotItem(
                                winc_ade_runtime::BotItemRequest {
                                    from_bot: i.from_bot.clone(),
                                    to_bot: i.to_bot.clone(),
                                    kind: BotItemKind::Task,
                                    branch: i.branch.clone(),
                                    worktree: i.worktree.clone(),
                                    title: format!("架构师跟进交付失败 {id}"),
                                    note: progress.error.clone(),
                                },
                            )) {
                                self.runtime_notices
                                    .push(format!("创建跟进任务失败 {id} {e}"));
                            }
                        }
                    }
                    self.ledger = l;
                    ctx.actions.request_redraw = true;
                    self.runtime_notices.push(msg);
                    self.delivery_rx = None;
                    ctx.actions.request_redraw = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.delivery_rx = None;
                    self.runtime_notices.push("交付中断".into());
                }
                _ => {}
            }
        }
        let events = self.runtime.drain_events();

        let mut redraw = false;
        let mut notices = std::mem::take(&mut self.runtime_notices);
        let mut refreshed = BTreeSet::new();
        for event in events {
            match event {
                RuntimeEvent::WorktreesUpdated { repo, .. } => {
                    refreshed.insert(repo);
                    redraw = true;
                }
                RuntimeEvent::StateChanged
                | RuntimeEvent::DiffReportUpdated(_)
                | RuntimeEvent::FileDiffUpdated(_) => {
                    redraw = true;
                }
                RuntimeEvent::WorktreeChecked {
                    repo,
                    path,
                    summary,
                } => {
                    if let Some(pending) = self.pending_remove.as_mut()
                        && pending.repo == repo
                        && pending.path == path
                    {
                        pending.check = Some(summary);
                    }
                    redraw = true;
                }
                RuntimeEvent::SchedulesChanged => {
                    self.reload_all_bot_schedules();
                    redraw = true;
                }
                RuntimeEvent::ScheduleRunUpdated(run) => {
                    if run.schedule_id.starts_with("@memory-")
                        && self.bots_auto_sync
                        && self.bots_repo_url.is_some()
                    {
                        self.bot_sync_dirty = true;
                        let _ = self.bot_sync_timer.send(Duration::from_secs(5));
                    }
                    if let Some(notice) = schedules::run_notice(&run) {
                        notices.push(notice);
                    }
                    redraw = true;
                }
                RuntimeEvent::Pong => {}
                RuntimeEvent::TaskDispatched(rec) => {
                    let from = rec.from_bot.as_deref().unwrap_or("Bot");
                    self.ensure_visible_worktree(&rec.repo, &rec.worktree);
                    if !self
                        .expanded_worktrees
                        .iter()
                        .any(|p| draw::same_path(p, &rec.worktree))
                    {
                        self.expanded_worktrees.insert(rec.worktree.clone());
                    }
                    if !self.external_daemon && !self.active_host_dispatches.contains_key(&rec.id) {
                        self.pending_dispatches.push_back(rec.clone());
                    }
                    notices.push(format!("已派工（{from} → {}）", rec.branch));
                    redraw = true;
                }
                RuntimeEvent::DispatchUpdated(rec) => {
                    if let Some(summary) = rec.summary {
                        notices.push(summary);
                    }
                    redraw = true;
                }
                RuntimeEvent::BotItemUpdated(_) | RuntimeEvent::BotUpdated(_) => {
                    redraw = true;
                }
                RuntimeEvent::Error(err) => {
                    notices.push(err.to_string());
                    redraw = true;
                }
            }
        }
        if redraw {
            let previous = std::mem::replace(&mut self.snapshot, self.runtime.snapshot());
            // 同步运行时已归一化后的项目与工作区顺序（例如附属工作树归并回主仓库后），
            // 以及运行时新增的可见工作树（如派工写入 state.visible_worktrees）。
            sync_visible_worktrees_from_snapshot(
                &mut self.visible_worktrees,
                &previous.visible_worktrees,
                &self.snapshot.visible_worktrees,
            );
            if self.snapshot.bots != previous.bots && self.snapshot.bots != self.bot_records {
                self.bot_records = self.snapshot.bots.clone();
                self.reload_all_bot_schedules();
                self.request_schedule_reload();
                self.rebuild_bot_entries();
                let max_seq = self
                    .bot_records
                    .iter()
                    .filter_map(|b| b.id.strip_prefix("bot-")?.parse::<u64>().ok())
                    .max()
                    .unwrap_or(0);
                self.next_bot_seq = self.next_bot_seq.max(max_seq.saturating_add(1));
                self.active_bot_id =
                    validate_active_bot_id(self.active_bot_id.as_deref(), &self.bot_records)
                        .map(str::to_owned);
            }
            // 仅对尚未有持久化显隐记录的仓库进行首次初始化（主工作树 + 已有会话的工作树）。
            // 若新快照中的工作树列表已变化（例如快照早于 WorktreesUpdated 到达或全量快照同步），
            // 也纳入本轮对账，避免下次收到事件时 previous 与 snapshot 相同而漏掉移除/重现恢复。
            for (repo, wts) in &self.snapshot.worktrees {
                if previous.worktrees.get(repo) != Some(wts) {
                    refreshed.insert(repo.clone());
                }
            }
            let mut changed = Vec::new();
            let mut fallback = None;
            for repo in &refreshed {
                let Some(wts) = self.snapshot.worktrees.get(repo) else {
                    continue;
                };
                let (did_change, removed, added) = reconcile_refreshed_worktrees(
                    &mut self.visible_worktrees,
                    repo,
                    previous.worktrees.get(repo).map(Vec::as_slice),
                    wts,
                    &self.snapshot.sessions,
                );
                if did_change {
                    changed.push(repo.clone());
                }
                apply_refreshed_worktree_expansion(
                    &mut self.expanded_worktrees,
                    &mut self.auto_expanded_running,
                    &self.nav_tree_prefs,
                    &removed,
                    &added,
                );
                for path in removed {
                    if self
                        .wt_client_picker
                        .as_ref()
                        .is_some_and(|(_, wt)| draw::same_path(wt, &path))
                    {
                        self.wt_client_picker = None;
                    }
                    if self
                        .pending_remove
                        .as_ref()
                        .is_some_and(|item| draw::same_path(&item.path, &path))
                    {
                        self.pending_remove = None;
                    }
                    if self
                        .selected_worktree
                        .as_ref()
                        .is_some_and(|sel| draw::same_path(sel, &path))
                        && !ctx
                            .agent_sessions
                            .iter()
                            .any(|s| s.active && s.bot_id.is_some())
                    {
                        fallback = Some(repo.clone());
                    }
                }
            }
            for repo in changed {
                self.save_visible_worktrees(&repo);
            }
            if let Some(repo) = fallback {
                self.selected_project = Some(repo.clone());
                self.selected_worktree = Some(repo.clone());
                self.selected_diff_file = None;
                self.diff_scroll = 0.0;
                self.save_ui_prefs();
                if self.view == MainView::Session {
                    ctx.actions.agent_action = Some(self.open_or_restore_worktree(repo.clone()));
                    self.send_cmd(
                        RuntimeCommand::LoadDiffFiles {
                            root: repo,
                            base_ref: None,
                        },
                        ctx,
                    );
                }
            }
            // 若选中项目被归一化归并，同步刷新选中项目指针。
            if let Some(sel) = &self.selected_project
                && !self.snapshot.projects.iter().any(|p| &p.root == sel)
            {
                self.selected_project = self
                    .snapshot
                    .ui
                    .selected_project
                    .clone()
                    .or_else(|| self.snapshot.projects.first().map(|p| p.root.clone()));
            }
            if self.selected_project.is_none() {
                self.selected_project = self.snapshot.projects.first().map(|p| p.root.clone());
                if self.selected_worktree.is_none() {
                    self.selected_worktree = self.selected_project.clone();
                }
            }
        }
        self.schedule_delivery(ctx);
        (redraw, notices)
    }

    fn schedule_delivery(&mut self, ctx: &mut HostContext<'_>) {
        if self.delivery_rx.is_some() || self.ledger_path.is_none() {
            return;
        }
        for i in &self.snapshot.items {
            if i.kind != BotItemKind::Merge
                || !i
                    .id
                    .strip_prefix("item-")
                    .is_some_and(|n| n.parse::<u64>().is_ok())
                || self.auto_checked.contains(&i.id)
                || self.ledger.dismissed.contains_key(&i.id)
            {
                continue;
            }
            let Some(t) = Ticket::read(i) else { continue };
            if !self.snapshot.projects.iter().any(|p| p.root == t.repo) {
                continue;
            }
            let Some(binding) = t.binding(i, &self.snapshot) else {
                continue;
            };
            let auto = self.ledger.settings.0[0]
                && t.proof.risk == "low"
                && !self.ledger.entries.contains_key(&i.id)
                && self
                    .snapshot
                    .bots
                    .iter()
                    .any(|b| b.id == i.from_bot && b.workspace_dir.as_ref() == Some(&t.repo));
            let observe = self.ledger.settings.0[3]
                && self.ledger.accepted.get(&i.id) == Some(&binding)
                && self
                    .ledger
                    .entries
                    .get(&i.id)
                    .is_none_or(|p| p.error.is_empty() && !p.pushed);
            if auto || observe {
                self.auto_checked.insert(i.id.clone());
                self.start_delivery(i.id.clone(), i.version, None, false, ctx);
                return;
            }
        }
    }

    fn record_delivery_error(&mut self, id: &str, err: String, ctx: &mut HostContext<'_>) {
        if let Some(path) = self.ledger_path.clone() {
            let mut next = self.ledger.clone();
            next.entries.entry(id.to_owned()).or_default().error = err.clone();
            if let Ok(()) = next.save(&path) {
                self.ledger = next;
            }
        }
        ctx.actions.notices.push(err);
        ctx.actions.request_redraw = true;
    }

    fn start_delivery(
        &mut self,
        id: String,
        v: u64,
        push: Option<bool>,
        accept: bool,
        ctx: &mut HostContext<'_>,
    ) {
        if self.delivery_rx.is_none()
            && let Some(path) = self.ledger_path.clone()
            && let Some(i) = self
                .snapshot
                .items
                .iter()
                .find(|i| i.id == id && i.version == v)
            && let Some(ticket) = Ticket::read(i)
            && self.snapshot.projects.iter().any(|p| p.root == ticket.repo)
        {
            if self.ledger.dismissed.contains_key(&id) {
                ctx.actions.notices.push("该提案已归档，请先恢复待决".into());
                return;
            }
            let Some(binding) = ticket.binding(i, &self.snapshot) else {
                self.record_delivery_error(&id, "派工或审查记录不匹配".into(), ctx);
                return;
            };
            let expected_base = self
                .snapshot
                .worktrees
                .get(&ticket.repo)
                .and_then(|trees| trees.iter().find(|t| t.path == ticket.repo))
                .and_then(|t| t.oid.clone());
            let wt = i.worktree.clone().unwrap();
            let independent = i.from_bot != i.to_bot;
            if ![&i.from_bot, &i.to_bot]
                .iter()
                .all(|id| self.snapshot.bots.iter().any(|b| &b.id == *id))
            {
                self.record_delivery_error(
                    &id,
                    "请核对派工架构师与审查 Bot 身份".into(),
                    ctx,
                );
                return;
            }
            let reviewed_base = ticket.reviewed_base(i, &self.snapshot);
            let passive =
                !accept
                    && push.is_none()
                    && self.ledger.settings.0[0]
                    && ticket.proof.risk == "low"
                    && !self.ledger.entries.contains_key(&id)
                    && self.snapshot.bots.iter().any(|b| {
                        b.id == i.from_bot && b.workspace_dir.as_ref() == Some(&ticket.repo)
                    });
            if !accept && !passive && self.ledger.accepted.get(&id) != Some(&binding) {
                self.record_delivery_error(&id, "请先完成桌面验收".into(), ctx);
                return;
            }
            if accept {
                self.auto_checked.remove(&id);
            }
            let (tx, rx) = mpsc::channel();
            self.delivery_rx = Some(rx);
            let mut ledger = self.ledger.clone();
            let wake = self.wake.clone();
            std::thread::spawn(move || {
                let settings = ledger.settings.clone();
                if accept {
                    let result = ticket.validate_source(&wt, independent).and_then(|()| {
                        let mut next = ledger.clone();
                        next.entries.remove(&id);
                        next.accepted.insert(id.clone(), binding);
                        next.save(&path)?;
                        ledger = next;
                        Ok(())
                    });
                    let msg = match result {
                        Ok(()) => "验收通过".into(),
                        Err(err) => {
                            ledger.entries.entry(id.clone()).or_default().error = err.clone();
                            let _ = ledger.save(&path);
                            format!("验收失败：{err}")
                        }
                    };
                    let _ = tx.send((ledger, msg));
                    wake.wake();
                    return;
                }
                if passive {
                    ledger.entries.entry(id.clone()).or_default().error = "执行中或上次中断".into();
                    let result = ledger.save(&path).and_then(|()| {
                        if independent && reviewed_base.is_none() {
                            return Err("独立审查与架构师验收凭据不匹配".into());
                        }
                        ticket.deliver_passive(
                            &wt,
                            &mut ledger,
                            &path,
                            &id,
                            binding,
                            (expected_base.as_deref(), reviewed_base.as_ref()),
                        )
                    });
                    let error = result
                        .err()
                        .map(|e| format!("待人工决策 · {e}"))
                        .unwrap_or_default();
                    ledger.entries.entry(id).or_default().error = error.clone();
                    let msg = ledger.save(&path).err().unwrap_or_else(|| {
                        if error.is_empty() {
                            "静态验收、合入与复测完成".into()
                        } else {
                            format!("交付失败 {error}")
                        }
                    });
                    let _ = tx.send((ledger, msg));
                    wake.wake();
                    return;
                }
                if push.is_none() && settings.0[3] {
                    let mut observed = ledger.entries.get(&id).cloned().unwrap_or_default();
                    if ticket.reconcile(&mut observed).is_ok() && observed.merged {
                        if settings.0[2] && !observed.tested && observed.error.is_empty() {
                            observed.error = "外部合入待复测，请确认复测".into();
                        }
                        ledger.entries.insert(id.clone(), observed);
                        let msg = ledger
                            .save(&path)
                            .err()
                            .unwrap_or_else(|| "已核对合入状态".into());
                        let _ = tx.send((ledger, msg));
                        wake.wake();
                        return;
                    }
                }
                let Some(push) = push else {
                    let _ = tx.send((ledger, "需要人工确认".into()));
                    wake.wake();
                    return;
                };
                let mut progress = ledger.entries.get(&id).cloned().unwrap_or_default();
                progress.error = "执行中或上次中断".into();
                let settings = ledger.settings.clone();
                let mut save = |p: &winc_ade_runtime::delivery::Progress| {
                    ledger.entries.insert(id.clone(), p.clone());
                    ledger.save(&path)
                };
                let res = save(&progress)
                    .and_then(|()| ticket.execute(&mut progress, push, &settings, &mut save));
                progress.error = res.err().unwrap_or_default();
                let msg = match save(&progress) {
                    Err(e) => e,
                    Ok(()) if progress.error.is_empty() => "交付完成".into(),
                    _ => format!("交付失败 {}", progress.error),
                };
                let _ = tx.send((ledger, msg));
                wake.wake();
            });
        } else {
            ctx.actions.notices.push("交付忙或项目未登记".into())
        }
        ctx.actions.request_redraw = true;
    }
    fn handle_hit(&mut self, target: HitTarget, ctx: &mut HostContext<'_>) {
        if !matches!(target, HitTarget::OpenBotFile(_)) {
            self.home_tree.pending = None;
        }
        if !matches!(target, HitTarget::HomeApply | HitTarget::HomeInput) {
            self.home_tree.edit = None;
            if self.focus == FocusTarget::HomeName {
                self.focus = FocusTarget::None;
            }
        }
        // Snapshot the outgoing selection before the host applies the click action.
        self.remember_foreground_session(ctx.agent_sessions);
        let ordinary_path = match &target {
            HitTarget::SelectWorktree(_, path)
            | HitTarget::NewSessionInProject(path)
            | HitTarget::NewSessionInWorktreeWithBackend { worktree: path, .. } => Some(path),
            _ => None,
        };
        if ordinary_path.is_some_and(|path| self.is_bot_home(path)) {
            ctx.actions
                .notices
                .push("Bot Home 只能通过 Bot 会话打开".to_owned());
            return;
        }
        match target {
            HitTarget::AddProject => {
                self.pending_folder = Some(FolderPurpose::Project);
                ctx.actions.pick_folder = true;
            }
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
                            a.note = "请先保存目录并等待同步完成".into()
                        }
                        11 => {
                            self.maintenance = p.clone();
                            let ids: Vec<_> = self
                                .bot_records
                                .iter()
                                .filter(|b| b.memory_enabled && !p.excluded.contains(&b.id))
                                .map(|b| b.id.clone())
                                .collect();
                            a.note = format!("请求梳理 {} 个 Bot，忙时延后", ids.len());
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
                                a.note = format!("预览 {count} 个文件，预计释放 {bytes} 字节")
                            } else {
                                a.note = format!("已清理 {count} 个文件")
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
            HitTarget::ToggleClientPicker => {
                self.client_picker_open = !self.client_picker_open;
                self.wt_client_picker = None;
                self.wt_menu_project = None;
            }
            HitTarget::NewSessionWithBackend(backend) => {
                self.client_picker_open = false;
                self.wt_client_picker = None;
                self.backend = backend;
                let Some(project_root) = self.selected_project.clone() else {
                    ctx.actions
                        .notices
                        .push("请先点击项目右侧 + 添加项目".to_owned());
                    return;
                };
                let Some(worktree_path) = self.ordinary_worktree(&project_root) else {
                    ctx.actions
                        .notices
                        .push("请先选择普通项目工作树".to_owned());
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
            HitTarget::ClosePopovers => {
                self.client_picker_open = false;
                self.wt_client_picker = None;
                self.wt_menu_project = None;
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
            HitTarget::ToggleIpc => {
                if self.external_daemon {
                    ctx.actions
                        .notices
                        .push("当前连接独立守护进程（winc-aded）".to_owned());
                } else {
                    self.ipc_enabled = !self.ipc_enabled;
                    if self.ipc_enabled {
                        self.start_embedded_ipc();
                        if self.embedded_ipc.is_some() {
                            ctx.actions
                                .notices
                                .push("已开启内嵌派工 IPC 监听".to_owned());
                        } else {
                            ctx.actions.notices.push("内嵌派工 IPC 启动失败".to_owned());
                        }
                    } else {
                        self.embedded_ipc = None;
                        ctx.actions
                            .notices
                            .push("已关闭内嵌派工 IPC 监听".to_owned());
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
            HitTarget::ToggleBotPanel => {
                if self.right_mode == RightPaneMode::BotPanel && self.diff_open {
                    self.right_mode = RightPaneMode::Tools;
                    if self.active_bot_id.is_some() {
                        self.bot_right_tab = Some(ShellToolsView::Files);
                    }
                } else {
                    self.diff_open = true;
                    self.right_mode = RightPaneMode::BotPanel;
                    self.bot_right_tab = None;
                    self.bot_panel_tab = BotPanelTab::Overview;
                    self.bot_panel_scroll = 0.0;
                    self.ensure_active_bot_id();
                    if self.bot_panel_tab == BotPanelTab::Files && self.bot_file_preview.is_none() {
                        self.refresh_bot_home_files_cache();
                    }
                }
                self.sync_layout_rects();
                self.save_ui_prefs();
                ctx.actions.request_redraw = true;
            }
            HitTarget::SelectToolsView(view) => self.on_tools_tab_clicked(ctx, view),
            HitTarget::OpenBotPanel(bot_id) => {
                self.bot_menu = None;
                self.set_active_bot_id(Some(bot_id));
                self.diff_open = true;
                self.right_mode = RightPaneMode::BotPanel;
                self.bot_right_tab = None;
                self.bot_panel_tab = BotPanelTab::Overview;
                self.bot_panel_scroll = 0.0;
                if self.bot_panel_tab == BotPanelTab::Files {
                    self.refresh_bot_home_files_cache();
                }
                self.sync_layout_rects();
                self.save_ui_prefs();
                ctx.actions.request_redraw = true;
            }
            HitTarget::ToggleScheduleEnabled {
                bot_id,
                schedule_id,
            } => {
                self.send_cmd(
                    RuntimeCommand::ToggleScheduleEnabled {
                        bot_id,
                        schedule_id,
                    },
                    ctx,
                );
                ctx.actions.request_redraw = true;
            }
            HitTarget::RunScheduleNow {
                bot_id,
                schedule_id,
            } => {
                self.send_cmd(
                    RuntimeCommand::RunScheduleNow {
                        bot_id,
                        schedule_id,
                    },
                    ctx,
                );
                ctx.actions.request_redraw = true;
            }
            HitTarget::DeleteSchedule {
                bot_id,
                schedule_id,
            } => {
                self.send_cmd(
                    RuntimeCommand::DeleteSchedule {
                        bot_id,
                        schedule_id,
                    },
                    ctx,
                );
                ctx.actions.request_redraw = true;
            }
            HitTarget::RefreshSchedules => {
                self.send_cmd(RuntimeCommand::ReloadSchedules, ctx);
                ctx.actions.request_redraw = true;
            }
            HitTarget::DeliverySetting(n) => {
                if self.delivery_rx.is_none()
                    && n < 5
                    && let Some(path) = self.ledger_path.clone()
                {
                    let mut next = self.ledger.clone();
                    next.settings.0[n] = !next.settings.0[n];
                    match next.save(&path) {
                        Ok(()) => {
                            self.ledger = next;
                            self.auto_checked.clear();
                            self.schedule_delivery(ctx);
                        }
                        Err(e) => ctx.actions.notices.push(e),
                    }
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::ApprovePlan(id, expected_version) => {
                if let Some(i) = self.snapshot.items.iter().find(|i| {
                    i.id == id
                        && i.kind == BotItemKind::Plan
                        && i.status == BotItemStatus::Open
                        && i.version == expected_version
                }) {
                    self.send_cmd(
                        RuntimeCommand::CompleteBotItem {
                            id,
                            expected_version,
                            verdict: Some(winc_ade_runtime::BotItemVerdict::Pass),
                            note: format!("主人确认实施\n{}", i.note),
                        },
                        ctx,
                    );
                }
            }
            HitTarget::AcceptDelivery(id, v) => {
                self.start_delivery(id, v, None, true, ctx);
            }
            HitTarget::Deliver(id, v, push) => {
                self.start_delivery(id, v, push, false, ctx);
            }
            HitTarget::DismissDelivery(id, v) => {
                if self.delivery_rx.is_some() {
                    ctx.actions.notices.push("正在执行其他交付任务，请稍候".into());
                    return;
                }
                let Some(path) = self.ledger_path.clone() else {
                    ctx.actions.notices.push("未找到交付账本路径".into());
                    return;
                };
                let Some(i) = self
                    .snapshot
                    .items
                    .iter()
                    .find(|i| i.id == id && i.version == v && i.kind == BotItemKind::Merge)
                else {
                    ctx.actions.notices.push("提案已变更或不存在".into());
                    return;
                };
                let reason = Ticket::read(i)
                    .and_then(|t| t.check_ancestor_readonly())
                    .map_or_else(
                        || "人工关闭 / 归档".into(),
                        |branch| format!("已合入 {branch}，人工关闭"),
                    );
                let mut next = self.ledger.clone();
                next.dismissed.insert(id.clone(), reason.clone());
                next.entries.remove(&id);
                next.accepted.remove(&id);
                match next.save(&path) {
                    Ok(()) => {
                        self.auto_checked.remove(&id);
                        self.ledger = next;
                        ctx.actions.notices.push(format!("已关闭提案 {id}：{reason}"));
                    }
                    Err(e) => ctx.actions.notices.push(format!("保存关闭状态失败：{e}")),
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::RestoreDelivery(id) => {
                if self.delivery_rx.is_some() {
                    ctx.actions.notices.push("正在执行其他交付任务，请稍候".into());
                    return;
                }
                let Some(path) = self.ledger_path.clone() else {
                    ctx.actions.notices.push("未找到交付账本路径".into());
                    return;
                };
                let mut next = self.ledger.clone();
                if next.dismissed.remove(&id).is_some() {
                    next.entries.remove(&id);
                    match next.save(&path) {
                        Ok(()) => {
                            self.auto_checked.remove(&id);
                            self.ledger = next;
                            ctx.actions.notices.push(format!("已恢复提案 {id} 为待决"));
                        }
                        Err(e) => ctx.actions.notices.push(format!("恢复提案失败：{e}")),
                    }
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::ShowBotItem(id) => {
                if self.view == MainView::Delivery
                    && let Some(i) = self.snapshot.items.iter().find(|i| i.id == id)
                {
                    self.handle_hit(HitTarget::OpenBotPanel(i.to_bot.clone()), ctx);
                }
                self.bot_panel_tab = BotPanelTab::Items;
                self.bot_panel_show_done = true;
                self.bot_panel_focus = Some(id);
                self.bot_panel_scroll = 0.0;
                self.bot_item_inline_action = None;
                ctx.actions.request_redraw = true;
            }
            HitTarget::ShowBotSchedule(id) => {
                self.bot_panel_tab = BotPanelTab::Schedules;
                self.bot_panel_focus = Some(id);
                self.bot_panel_scroll = 0.0;
                ctx.actions.request_redraw = true;
            }
            HitTarget::SelectBotPanelTab(tab) => {
                self.bot_panel_focus = None;
                if self.bot_panel_tab != tab {
                    self.bot_panel_tab = tab;
                    self.bot_panel_scroll = 0.0;
                    self.bot_item_inline_action = None;
                    if tab == BotPanelTab::Files && self.bot_file_preview.is_none() {
                        self.refresh_bot_home_files_cache();
                    }
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::CloseBotPanel => {
                self.right_mode = RightPaneMode::Tools;
                self.sync_layout_rects();
                self.save_ui_prefs();
                ctx.actions.request_redraw = true;
            }
            HitTarget::SelectBotPanelBot(bot_id) => {
                self.set_active_bot_id(Some(bot_id));
                if self.bot_panel_tab == BotPanelTab::Files {
                    self.refresh_bot_home_files_cache();
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::ToggleBotItemSectionDone => {
                self.bot_panel_show_done = !self.bot_panel_show_done;
                ctx.actions.request_redraw = true;
            }
            HitTarget::ToggleBotItemActionComplete(id) => {
                if matches!(
                    self.bot_item_inline_action.as_ref(),
                    Some(BotItemInlineAction::Complete(cur)) if cur == &id
                ) {
                    self.bot_item_inline_action = None;
                } else {
                    self.bot_item_inline_action = Some(BotItemInlineAction::Complete(id));
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::ToggleBotItemActionReassign(id) => {
                if matches!(
                    self.bot_item_inline_action.as_ref(),
                    Some(BotItemInlineAction::Reassign(cur)) if cur == &id
                ) {
                    self.bot_item_inline_action = None;
                } else {
                    self.bot_item_inline_action = Some(BotItemInlineAction::Reassign(id));
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::CompleteBotItem {
                id,
                verdict,
                expected_version,
            } => {
                self.bot_item_inline_action = None;
                self.send_cmd(
                    RuntimeCommand::CompleteBotItem {
                        id,
                        verdict,
                        note: "completed in bot panel".to_owned(),
                        expected_version,
                    },
                    ctx,
                );
                ctx.actions.request_redraw = true;
            }
            HitTarget::ReassignBotItem {
                id,
                to_bot,
                expected_version,
            } => {
                self.bot_item_inline_action = None;
                self.send_cmd(
                    RuntimeCommand::ReassignBotItem {
                        id,
                        to_bot,
                        note: Some("reassigned in bot panel".to_owned()),
                        expected_version,
                    },
                    ctx,
                );
                ctx.actions.request_redraw = true;
            }
            HitTarget::DeliveryDiff(id) => {
                if let Some(i) = self.snapshot.items.iter().find(|i| i.id == id)
                    && let Some(t) = Ticket::read(i)
                    && let Some(wt) = i.worktree.clone()
                    && self.snapshot.dispatches.iter().any(|d| {
                        d.repo == t.repo
                            && d.worktree == wt
                            && d.branch == t.source
                            && d.base_ref.as_ref() == Some(&t.target)
                    })
                    && !t.target.starts_with('-')
                {
                    if self.is_bot_home(&wt)
                        || !self.snapshot.projects.iter().any(|p| p.root == t.repo)
                    {
                        self.record_delivery_error(
                            &id,
                            "无法展示未登记项目或 Bot Home".into(),
                            ctx,
                        );
                        return;
                    }
                    if !wt.exists() {
                        self.record_delivery_error(
                            &id,
                            format!(
                                "派工工作树不存在（可能已删除）：{}。若提交已合入，请点「关闭/归档」。",
                                wt.display()
                            ),
                            ctx,
                        );
                        return;
                    }
                    self.view = MainView::Session;
                    self.selected_project = Some(t.repo);
                    self.selected_worktree = Some(wt.clone());
                    self.selected_diff_file = None;
                    self.diff_scroll = 0.0;
                    self.exit_review_or_editor(ctx);
                    self.right_mode = RightPaneMode::Tools;
                    self.diff_open = true;
                    self.send_cmd(
                        RuntimeCommand::LoadDiffFiles {
                            root: wt,
                            base_ref: Some(format!("refs/heads/{}", t.target)),
                        },
                        ctx,
                    );
                    self.sync_layout_rects();
                }
            }
            HitTarget::JumpBotItemWorktree(wt) => {
                let repo = self
                    .snapshot
                    .worktrees
                    .iter()
                    .find_map(|(r, list)| list.iter().any(|w| w.path == wt).then(|| r.clone()))
                    .or_else(|| {
                        self.snapshot
                            .projects
                            .iter()
                            .find(|p| wt.starts_with(&p.root))
                            .map(|p| p.root.clone())
                    })
                    .unwrap_or_else(|| wt.clone());
                self.handle_hit(HitTarget::SelectWorktree(repo, wt), ctx);
            }
            HitTarget::HomeRefresh => self.refresh_bot_home_files_cache(),
            HitTarget::HomeCancel => {}
            HitTarget::HomeInput => self.focus = FocusTarget::HomeName,
            HitTarget::HomeEdit(action, path) => {
                let mut field = TextField::default();
                if action == HomeAction::Rename {
                    field.set_text(&path.file_name().unwrap_or_default().to_string_lossy());
                }
                self.home_tree.edit = Some((action, path, field));
                self.bot_panel_scroll = 0.;
                self.focus = FocusTarget::HomeName;
            }
            HitTarget::HomeApply => match self.home_tree.apply() {
                Ok(()) => {
                    self.focus = FocusTarget::None;
                    self.refresh_bot_home_files_cache();
                }
                Err(err) => ctx.actions.notices.push(format!("Bot 文件操作失败：{err}")),
            },
            HitTarget::HomeEditor(path) => {
                if self.home_tree.editable(&path) {
                    self.bot_file_preview = None;
                    ctx.actions.open_file = Some((path, ShellFileOpenSource::Tools));
                }
            }
            HitTarget::OpenBotFile(path) => {
                let Some(entry) = self.bot_home_files_cache.iter().find(|e| e.path == path) else {
                    return;
                };
                let previous = self.home_tree.pending.take();
                if entry.directory {
                    self.home_tree.toggle(path);
                    self.refresh_bot_home_files_cache();
                } else if previous.is_some_and(|(p, when)| {
                    p == path && when.elapsed() < Duration::from_millis(350)
                }) && !entry.managed
                {
                    self.handle_hit(HitTarget::HomeEditor(path), ctx);
                } else {
                    self.home_tree.pending = Some((path, Instant::now()));
                    let wake = self.wake.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(350));
                        wake.wake();
                    });
                }
            }
            HitTarget::CloseBotFilePreview => {
                self.bot_file_preview = None;
                self.bot_panel_scroll = 0.0;
                if self.bot_panel_tab == BotPanelTab::Files {
                    self.refresh_bot_home_files_cache();
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::CancelDispatch(dispatch_id) => {
                let can_cancel = self.snapshot.dispatches.iter().any(|d| {
                    d.id == dispatch_id
                        && matches!(d.status, DispatchStatus::Queued | DispatchStatus::Running)
                });
                if can_cancel {
                    self.send_cmd(
                        RuntimeCommand::UpdateDispatchStatus {
                            dispatch_id,
                            status: DispatchStatus::Failed,
                            summary: Some("cancelled in bot panel".to_owned()),
                            error_code: Some("cancelled".to_owned()),
                            retry_at: None,
                            provider_session_id: None,
                        },
                        ctx,
                    );
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::RetryDispatch(dispatch_id) => {
                let req = self
                    .snapshot
                    .dispatches
                    .iter()
                    .find(|d| d.id == dispatch_id && d.status == DispatchStatus::Failed)
                    .map(|d| DispatchRequest {
                        repo: d.repo.clone(),
                        branch: d.branch.clone(),
                        base_ref: d.base_ref.clone(),
                        worktree_path: Some(d.worktree.clone()),
                        backend: None,
                        brief: d.brief.clone(),
                        from_bot: d.from_bot.clone(),
                        model: d.model.clone(),
                        effort: d.effort.clone(),
                        permissions: d.permissions.clone(),
                        fallback_backends: Vec::new(),
                    });
                if let Some(req) = req {
                    self.send_cmd(RuntimeCommand::DispatchTask(req), ctx);
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::OpenBotFolder(bot_id) => {
                self.bot_menu = None;
                if let Some(rec) = self.bot_records.iter().find(|b| b.id == bot_id) {
                    let paths = ensure_bot_workspace(&self.active_bots_root(), rec);
                    open_dir_in_os(&paths.home_dir);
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
            HitTarget::SelectSession(session_id) => {
                self.wt_client_picker = None;
                self.client_picker_open = false;
                let mut open_wt = None;
                if let Some(s) = self.snapshot.sessions.iter().find(|s| s.id == session_id) {
                    if self.is_bot_home(&s.worktree_path) {
                        ctx.actions
                            .notices
                            .push("Bot Home 只能通过 Bot 会话打开".to_owned());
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
                        .push("Bot Home 的旧会话缺少 Bot 身份，请从 Bot 入口新建会话".to_owned());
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
        }
        ctx.actions.request_redraw = true;
    }

    fn submit_composer(&mut self, ctx: &mut HostContext<'_>) {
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

    fn confirm_create_bot(&mut self, ctx: &mut HostContext<'_>) {
        let Some(draft) = self.bot_modal.take() else {
            return;
        };
        let raw_name = draft.name.text().trim().to_owned();
        let name = if raw_name.is_empty() {
            "小秘书".to_owned()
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

    fn active_field_mut(&mut self) -> Option<&mut TextField> {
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

    fn handle_key_event(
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

    fn handle_wheel(&mut self, delta: MouseScrollDelta, ctx: &mut HostContext<'_>) {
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

// Keep tab selection independent of the window/runtime so all transitions share
// the same open/redraw contract.
fn select_right_tab(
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
                .push("Bot Home 只能通过 Bot 会话打开".to_owned());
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
                        format!("{} 角色", rec.backend.name())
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
                        let flag = |on| if on { "开" } else { "关" };
                        vec![
                            format!(
                                "梳理 {}",
                                ["手动", "每日", "每周"]
                                    .get(p.mode as usize)
                                    .unwrap_or(&"关")
                            ),
                            format!(
                                "周{}",
                                "日一二三四五六".chars().nth(p.day.into()).unwrap_or('日')
                            ),
                            format!("{:02} 时", p.hour),
                            format!("{:02} 分", p.minute),
                            format!("20 KiB {}", flag(p.capacity)),
                            format!("切换 {}", bot.map_or("无", |b| b.name.as_str())),
                            format!(
                                "参与 {}",
                                flag(bot.is_some_and(
                                    |b| b.memory_enabled && !p.excluded.contains(&b.id)
                                ))
                            ),
                            format!("每日清理 {}", flag(p.clean)),
                            format!("临时 {} 天", p.days[0]),
                            format!("日志 {} 天", p.days[1]),
                            format!("派工 {} 天", p.days[2]),
                            "立即梳理".into(),
                            if a.preview.is_some() {
                                "确认清理"
                            } else {
                                "预览清理"
                            }
                            .into(),
                            a.note.clone(),
                            "本地时间 · 离线设备可能重复执行 · 立即梳理会保存维护策略".into(),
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

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

const AGY_QUOTA_REFRESH_INTERVAL: Duration = Duration::from_secs(300);

impl WincAdeShell {
    fn start_bot_session(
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

    fn set_active_bot_id(&mut self, bot_id: Option<String>) {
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

    fn follow_bot_session(&mut self, sessions: &[ShellAgentSession]) {
        let active = sessions.iter().find(|s| s.active);
        let key = active.map(|s| (s.worktree.clone(), s.backend_key.to_owned(), s.id.clone()));
        if self.followed_bot_session != key {
            self.followed_bot_session = key;
            if let Some(session) = active {
                self.set_active_bot_id(session.bot_id.clone());
            }
        }
    }

    fn ensure_active_bot_id(&mut self) {
        if self.active_bot_id.is_some()
            && validate_active_bot_id(self.active_bot_id.as_deref(), &self.bot_records).is_none()
        {
            self.set_active_bot_id(None);
        }
    }

    fn refresh_bot_home_files_cache(&mut self) {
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

    fn has_connected_backend(sessions: &[ShellAgentSession], backend: Backend) -> bool {
        sessions
            .iter()
            .any(|s| backend_from_key(s.backend_key) == backend)
    }

    fn drain_agy_quota_probe(&mut self) -> bool {
        let mut changed = false;
        while let Ok(res) = self.agy_probe_rx.try_recv() {
            self.agy_probe_in_flight = false;
            match res {
                Ok(snap) => {
                    self.agy_quota_cache = Some(snap);
                }
                Err(err) => {
                    let existing_buckets = self
                        .agy_quota_cache
                        .as_ref()
                        .map(|s| s.buckets.clone())
                        .unwrap_or_default();
                    self.agy_quota_cache = Some(AgentQuotaSnapshot {
                        backend: Backend::Antigravity,
                        tier: None,
                        buckets: existing_buckets,
                        updated_at: now_secs(),
                        error: Some(err),
                    });
                }
            }
            changed = true;
        }
        changed
    }

    fn maybe_spawn_agy_quota_probe(&mut self, sessions: &[ShellAgentSession], force: bool) {
        if self.agy_probe_in_flight || !Self::has_connected_backend(sessions, Backend::Antigravity)
        {
            return;
        }
        let due = force
            || self
                .agy_last_probe_at
                .is_none_or(|t| t.elapsed() >= AGY_QUOTA_REFRESH_INTERVAL);
        if !due {
            return;
        }
        self.agy_probe_in_flight = true;
        self.agy_last_probe_at = Some(Instant::now());
        let tx = self.agy_probe_tx.clone();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let result = probe_agy_quota(None);
            let _ = tx.send(result);
            wake.wake();
        });
    }

    fn drain_codex_quota_probe(&mut self) -> bool {
        let mut changed = false;
        while let Ok(res) = self.codex_probe_rx.try_recv() {
            self.codex_probe_in_flight = false;
            match res {
                Ok(snap) => {
                    self.codex_quota_cache = Some(snap);
                }
                Err(err) => {
                    let existing_buckets = self
                        .codex_quota_cache
                        .as_ref()
                        .map(|s| s.buckets.clone())
                        .unwrap_or_default();
                    self.codex_quota_cache = Some(AgentQuotaSnapshot {
                        backend: Backend::Codex,
                        tier: None,
                        buckets: existing_buckets,
                        updated_at: now_secs(),
                        error: Some(err),
                    });
                }
            }
            changed = true;
        }
        changed
    }

    fn maybe_spawn_codex_quota_probe(
        &mut self,
        host_quotas: &[winc_app::shell::ShellAgentQuota],
        force: bool,
    ) {
        if self.codex_probe_in_flight {
            return;
        }
        let host_has_live = host_quotas
            .iter()
            .any(|q| q.backend_key == Backend::Codex.key() && !q.windows.is_empty());
        if !force && host_has_live {
            return;
        }
        let due = force
            || self
                .codex_last_probe_at
                .is_none_or(|t| t.elapsed() >= AGY_QUOTA_REFRESH_INTERVAL);
        if !due {
            return;
        }
        self.codex_probe_in_flight = true;
        self.codex_last_probe_at = Some(Instant::now());
        let tx = self.codex_probe_tx.clone();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let result = probe_codex_quota(None);
            let _ = tx.send(result);
            wake.wake();
        });
    }

    fn build_connected_quotas(
        &self,
        sessions: &[ShellAgentSession],
        host_quotas: &[winc_app::shell::ShellAgentQuota],
        order: [Backend; 4],
    ) -> Vec<AgentQuotaSnapshot> {
        let mut connected = BTreeSet::new();
        for s in sessions {
            connected.insert(s.backend_key);
        }
        for q in host_quotas {
            if !q.windows.is_empty() || q.tier.is_some() {
                connected.insert(q.backend_key);
            }
        }
        if self
            .codex_quota_cache
            .as_ref()
            .is_some_and(|s| !s.buckets.is_empty())
        {
            connected.insert(Backend::Codex.key());
        }
        let now = now_secs();
        let mut out = Vec::new();
        for backend in order {
            if !connected.contains(backend.key()) {
                continue;
            }
            if backend == Backend::Antigravity
                && let Some(cached) = &self.agy_quota_cache
            {
                out.push(cached.clone());
                continue;
            }
            if let Some(hq) = host_quotas.iter().find(|q| q.backend_key == backend.key()) {
                let mut buckets: Vec<QuotaBucket> = hq
                    .windows
                    .iter()
                    .map(|w| QuotaBucket {
                        group: backend.name().to_owned(),
                        label: format_window_label(w.minutes),
                        window_minutes: w.minutes,
                        remaining_pct: w.remaining.clamp(0.0, 100.0),
                        resets_at: w.resets_at,
                        note: None,
                    })
                    .collect();
                let mut error = None;
                if buckets.is_empty()
                    && backend == Backend::Codex
                    && let Some(cached) = &self.codex_quota_cache
                {
                    buckets = cached.buckets.clone();
                    if buckets.is_empty() {
                        error = cached.error.clone();
                    }
                }
                buckets.sort_by_key(|b| b.window_minutes);
                out.push(AgentQuotaSnapshot {
                    backend,
                    tier: hq.tier.clone(),
                    buckets,
                    updated_at: now,
                    error,
                });
            } else if backend == Backend::Codex
                && let Some(cached) = &self.codex_quota_cache
            {
                out.push(cached.clone());
            } else {
                out.push(AgentQuotaSnapshot {
                    backend,
                    tier: None,
                    buckets: Vec::new(),
                    updated_at: now,
                    error: None,
                });
            }
        }
        out
    }
}

const TEMP_WT_HIDE_SECS: u64 = 5 * 60;
const TEMP_WT_DELETE_SECS: u64 = 24 * 60 * 60;
const TEMP_WT_CHECK_INTERVAL_SECS: u64 = 15;
const TEMP_WT_DELETE_RETRY_SECS: u64 = 10 * 60;

#[derive(Debug, Clone, PartialEq, Eq)]
enum TempWorktreeAction {
    Hide { repo: PathBuf, worktree: PathBuf },
    Delete { repo: PathBuf, worktree: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TempWorktreeMeta {
    repo: PathBuf,
    from_bot: Option<String>,
}

type AgentScopeKey = (PathBuf, Option<String>);

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum SessionTabScope {
    Bot(String),
    Worktree(PathBuf),
}

struct SessionTabId {
    worktree: PathBuf,
    backend_key: String,
    session_id: String,
}
