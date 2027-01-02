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
fn delivery_path() -> Option<PathBuf> {
    winc_ade_runtime::delivery_path()
}
fn effective_items(items: &[BotItemRecord], ledger: &Ledger) -> Vec<BotItemRecord> {
    let mut rows = items.to_vec();
    for i in &mut rows {
        if i.kind == BotItemKind::Merge && ledger.is_closed(&i.id) {
            i.status = BotItemStatus::Done;
        }
    }
    rows.sort_by_key(|i| std::cmp::Reverse(i.updated_at));
    let mut seen = BTreeSet::new();
    rows.retain(|i| seen.insert(i.id.clone()));
    rows
}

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

/// 外部文件临时项目工作区（仅在内存中维护，不写入持久化项目列表）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExternalWorkspace {
    /// 已打开的外部文件路径列表（按打开顺序去重保存）。
    pub files: Vec<PathBuf>,
    /// 当前激活的外部文件路径。
    pub active_file: Option<PathBuf>,
    /// 左侧导航中的临时项目列表是否折叠。
    pub collapsed: bool,
}

/// 比较两个外部文件路径是否相同（Windows 下忽略大小写与分隔符差异）。
#[must_use]
pub fn external_paths_equal(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(windows)]
    {
        let norm = |p: &Path| {
            p.to_string_lossy()
                .replace('/', "\\")
                .trim_start_matches(r"\\?\")
                .to_ascii_lowercase()
        };
        norm(a) == norm(b)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

impl ExternalWorkspace {
    /// 添加或激活一组外部文件（按路径去重，保留打开顺序）。
    pub fn add_files(&mut self, paths: &[PathBuf]) {
        for path in paths {
            if let Some(existing) = self.files.iter().find(|p| external_paths_equal(p, path)) {
                self.active_file = Some(existing.clone());
            } else {
                self.files.push(path.clone());
                self.active_file = Some(path.clone());
            }
        }
    }

    /// 根据宿主当前实际打开的外部文件标签同步临时项目文件列表。
    pub fn sync_files(&mut self, open_paths: &[PathBuf]) {
        self.files
            .retain(|p| open_paths.iter().any(|open| external_paths_equal(p, open)));
        for path in open_paths {
            if !self.files.iter().any(|p| external_paths_equal(p, path)) {
                self.files.push(path.clone());
            }
        }
        if self
            .active_file
            .as_ref()
            .is_some_and(|active| !self.files.iter().any(|p| external_paths_equal(p, active)))
        {
            self.active_file = self.files.last().cloned();
        }
    }
}

/// Bot Home 文件只读预览最大读取字节数（64 KiB）。
pub const BOT_FILE_PREVIEW_MAX_BYTES: usize = 64 * 1024;

/// Bot 任务单卡片当前展开的内联操作类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotItemInlineAction {
    /// 展开「完成」操作栏（审查结论或确认完成）。
    Complete(String),
    /// 展开「转交」操作栏（选择目标 Bot）。
    Reassign(String),
}

/// 按当前 Bot 过滤分组后的任务单引用集合。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct BotItemGroups<'a> {
    /// 待处理（`status == Open` 且指向当前 Bot，或无当前 Bot 时全部 Open）。
    pub received: Vec<&'a BotItemRecord>,
    /// 已发出（`status == Open` 且由当前 Bot 发起指向他人）。
    pub outgoing: Vec<&'a BotItemRecord>,
    /// 已完成/已取消（`status != Open` 且与当前 Bot 相关，或无当前 Bot 时全部非 Open）。
    pub done: Vec<&'a BotItemRecord>,
}

/// Bot Home 文件清单分组。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotHomeFileGroup {
    /// 核心配置。
    Core,
    /// 专题记忆（`memory/*.md`）。
    Memory,
    /// 私有技能（`skills/<name>/SKILL.md`）。
    Skill,
    /// 其他文件与目录。
    Other,
}

/// Bot Home 目录中的单个可预览文件条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotHomeFileEntry {
    /// 相对顶层的缩进深度。
    pub depth: usize,
    /// 是否为目录。
    pub directory: bool,
    /// 目录是否展开。
    pub expanded: bool,
    /// 系统托管，仅供预览。
    pub managed: bool,
    /// 文件绝对路径。
    pub path: PathBuf,
    /// 展示用文件名或相对标签。
    pub title: String,
    /// 所属分组。
    pub group: BotHomeFileGroup,
}

/// Bot Home 文件只读预览状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotFilePreview {
    /// 文件绝对路径。
    pub path: PathBuf,
    /// 展示标题。
    pub title: String,
    /// 文件文本内容（或友好错误提示）。
    pub content: String,
    /// 内容是否因超出字节上限而被截断。
    pub truncated: bool,
}

/// 将任务单按 `active_bot_id` 划分为 `received` / `outgoing` / `done` 三组。
#[must_use]
pub fn partition_bot_items<'a>(
    items: &'a [BotItemRecord],
    active_bot_id: Option<&str>,
) -> BotItemGroups<'a> {
    let mut groups = BotItemGroups::default();
    for item in items {
        if item.status == BotItemStatus::Open {
            match active_bot_id {
                Some(bot_id) => {
                    if item.to_bot == bot_id {
                        groups.received.push(item);
                    } else if item.from_bot == bot_id {
                        groups.outgoing.push(item);
                    }
                }
                None => groups.received.push(item),
            }
        } else {
            let matches_bot = match active_bot_id {
                Some(bot_id) => item.to_bot == bot_id || item.from_bot == bot_id,
                None => true,
            };
            if matches_bot {
                groups.done.push(item);
            }
        }
    }
    groups
}

/// 统计 `status == BotItemStatus::Open` 时每个 `to_bot` 的待处理任务单数量。
#[must_use]
pub fn count_open_items_by_bot(items: &[BotItemRecord]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for item in items {
        if item.status == BotItemStatus::Open {
            *counts.entry(item.to_bot.clone()).or_insert(0) += 1;
        }
    }
    counts
}

fn pending_counts(items: &[BotItemRecord]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for item in items.iter().filter(|i| {
        i.status == BotItemStatus::Open && matches!(i.kind, BotItemKind::Plan | BotItemKind::Merge)
    }) {
        *counts.entry(item.to_bot.clone()).or_default() += 1;
    }
    counts
}

/// 将右侧 `BotPanel` 的数据严格限制在当前选中的 `active_bot_id` 作用域内。
///
/// 当 `active_bot_id` 为 `None` 时返回全空集合，绝不跨 Bot 混排。
fn scope_bot_panel_data<'a>(
    items: &'a [BotItemRecord],
    dispatches: &'a [DispatchRecord],
    sessions: &'a [ShellAgentSession],
    active_bot_id: Option<&str>,
) -> (
    BotItemGroups<'a>,
    Vec<&'a DispatchRecord>,
    Vec<&'a ShellAgentSession>,
) {
    let Some(id) = active_bot_id else {
        return (BotItemGroups::default(), Vec::new(), Vec::new());
    };
    let item_groups = partition_bot_items(items, Some(id));
    let bot_dispatches = partition_bot_dispatches(dispatches, Some(id));
    let dispatch_ids: BTreeSet<_> = bot_dispatches.iter().map(|d| d.id.as_str()).collect();
    let bot_sessions = sessions
        .iter()
        .filter(|s| {
            s.bot_id.as_deref() == Some(id)
                || (s.bot_id.is_none()
                    && s.dispatch_id
                        .as_deref()
                        .is_some_and(|d| dispatch_ids.contains(d)))
        })
        .collect();
    (item_groups, bot_dispatches, bot_sessions)
}

/// 校验当前 `active_bot_id` 是否仍存在于 `bot_records`；已删除时返回 `None`。
fn validate_active_bot_id<'a>(
    active_bot_id: Option<&'a str>,
    bot_records: &[BotRecord],
) -> Option<&'a str> {
    active_bot_id.filter(|id| bot_records.iter().any(|b| b.id == *id))
}

/// 按 `active_bot_id` 过滤派工记录并按 `updated_at` 降序、`id` 降序排列。
#[must_use]
pub fn partition_bot_dispatches<'a>(
    dispatches: &'a [DispatchRecord],
    active_bot_id: Option<&str>,
) -> Vec<&'a DispatchRecord> {
    let mut out: Vec<&'a DispatchRecord> = dispatches
        .iter()
        .filter(|d| match active_bot_id {
            Some(bot_id) => d.from_bot.as_deref() == Some(bot_id),
            None => true,
        })
        .collect();
    out.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| b.id.cmp(&a.id))
    });
    out
}

/// 收集 Bot Home 顶层条目，子目录按需加载。
#[must_use]
pub fn collect_bot_home_files(paths: &BotHomePaths) -> Vec<BotHomeFileEntry> {
    home_tree::HomeTree::default().list(&paths.home_dir)
}

/// 安全读取 Bot Home 文件内容（上限 `max_bytes`，按 UTF-8 字符边界截断，绝不 panic）。
#[must_use]
pub fn read_bot_file_preview(path: &Path, max_bytes: usize) -> BotFilePreview {
    let title = path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(err) => {
            return BotFilePreview {
                path: path.to_path_buf(),
                title,
                content: format!("无法读取文件：{err}"),
                truncated: false,
            };
        }
    };
    let mut buf = Vec::new();
    let limit = (max_bytes as u64).saturating_add(1);
    if let Err(err) = file.take(limit).read_to_end(&mut buf) {
        return BotFilePreview {
            path: path.to_path_buf(),
            title,
            content: format!("无法读取文件：{err}"),
            truncated: false,
        };
    }
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
    }
    let content = if truncated {
        match String::from_utf8(buf) {
            Ok(s) => s,
            Err(err) => {
                let valid = err.utf8_error().valid_up_to();
                let raw = err.into_bytes();
                String::from_utf8_lossy(&raw[..valid]).into_owned()
            }
        }
    } else {
        String::from_utf8_lossy(&buf).into_owned()
    };
    BotFilePreview {
        path: path.to_path_buf(),
        title,
        content,
        truncated,
    }
}

/// Krabo 默认窗口标题。
pub const APP_TITLE: &str = "Krabo";

/// Krabo 独立试用版默认窗口标题（与 [`APP_TITLE`] 一致）。
pub const KRABO_APP_TITLE: &str = APP_TITLE;

/// Krabo 独立的 Windows `AppUserModelID`。
pub const APP_USER_MODEL_ID: &str = "dev.krabo.app";

/// ADE 旧入口的单实例锁与管道前缀（保留兼容，避免与现有实例冲突）。
pub const INSTANCE_NAME: &str = "winc-ade";

/// Krabo 正式主程序与试用入口的单实例锁与管道前缀。
pub const KRABO_INSTANCE_NAME: &str = "krabo";

/// 按可执行文件名解析启动选项：显示标题统一为 `Krabo`，保留旧入口与 `krabo` 入口各自的单实例锁。
#[must_use]
fn shell_options_for_executable(exe_stem: Option<&str>) -> ShellOptions {
    let is_krabo = exe_stem.is_some_and(|stem| stem.eq_ignore_ascii_case("krabo"));
    let instance_name = if is_krabo {
        KRABO_INSTANCE_NAME
    } else {
        INSTANCE_NAME
    };
    ShellOptions {
        title: APP_TITLE.to_owned(),
        app_id: Some(APP_USER_MODEL_ID.to_owned()),
        instance_name: Some(instance_name.to_owned()),
        skip_classic_restore: true,
    }
}

/// 构造 Krabo / `winc-ade` 启动选项（与经典 `winc` 隔离进程身份与现场状态）。
#[must_use]
pub fn shell_options() -> ShellOptions {
    let exe_stem = std::env::current_exe()
        .ok()
        .and_then(|path| path.file_stem().map(|s| s.to_string_lossy().into_owned()));
    shell_options_for_executable(exe_stem.as_deref())
}

/// 构造挂载到 [`winc_app::run_with_shell`] 的外壳工厂。
pub fn shell_factory() -> ShellFactory {
    Box::new(|wake| Box::new(WincAdeShell::new(wake)))
}

#[derive(Clone)]
enum AppWake {
    Host(ShellWake),
    #[cfg(test)]
    Noop,
}
impl AppWake {
    fn wake(&self) {
        match self {
            Self::Host(wake) => wake.wake(),
            #[cfg(test)]
            Self::Noop => {}
        }
    }
}

struct BotSyncResult {
    root: PathBuf,
    url: String,
    result: Result<BotSyncOutcome, BotSyncError>,
}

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

fn next_free_bot_color(existing: &[BotRecord]) -> u8 {
    let len = draw::BADGE_COLOR_COUNT;
    let mut taken = vec![false; len];
    for rec in existing {
        let slot = rec
            .color
            .map(usize::from)
            .filter(|&s| s < len)
            .unwrap_or_else(|| draw::badge_slot_hash(&rec.name, len));
        taken[slot] = true;
    }
    let start = existing.len() % len;
    (0..len)
        .map(|offset| (start + offset) % len)
        .find(|&candidate| !taken[candidate])
        .unwrap_or(start) as u8
}

fn unread_worktrees<'a>(
    viewed: &mut BTreeMap<(String, String), Instant>,
    sessions: &'a [ShellAgentSession],
    active: Option<&Path>,
) -> BTreeSet<&'a Path> {
    let mut unread = BTreeSet::new();
    for session in sessions {
        let Some(done) = session.completed_at else {
            continue;
        };
        if session.bot_id.is_some() {
            continue;
        }
        let path = session.worktree.as_path();
        let key = (session.backend_key.to_owned(), session.id.clone());
        if viewed.get(&key).is_some_and(|seen| *seen >= done) {
            continue;
        }
        if active == Some(path) && session.active {
            viewed.insert(key, done);
        } else {
            unread.insert(path);
        }
    }
    unread
}

fn unread_bots<'a>(
    viewed: &mut BTreeMap<(String, String), Instant>,
    sessions: &'a [ShellAgentSession],
    active_bot_id: Option<&str>,
) -> BTreeSet<&'a str> {
    let mut unread = BTreeSet::new();
    for session in sessions {
        let Some(bot_id) = session.bot_id.as_deref() else {
            continue;
        };
        let Some(done) = session.completed_at else {
            continue;
        };
        let key = (session.backend_key.to_owned(), session.id.clone());
        if viewed.get(&key).is_some_and(|seen| *seen >= done) {
            continue;
        }
        if active_bot_id == Some(bot_id) && session.active {
            viewed.insert(key, done);
        } else {
            unread.insert(bot_id);
        }
    }
    unread
}

fn bot_entry_from_record_with_collapsed(rec: &BotRecord, collapsed: bool) -> BotEntry {
    let preview = if rec.system_prompt.trim().is_empty() {
        format!("默认客户端：{}", rec.backend.name())
    } else {
        rec.system_prompt.trim().to_owned()
    };
    BotEntry {
        has_repository: rec.workspace_dir.is_some(),
        id: rec.id.clone(),
        name: rec.name.clone(),
        avatar: rec.avatar.clone(),
        color: rec.color,
        preview,
        backend: rec.backend,
        collapsed,
    }
}

fn bot_entry_from_record(rec: &BotRecord) -> BotEntry {
    bot_entry_from_record_with_collapsed(rec, nav_tree_prefs::DEFAULT_BOT_COLLAPSED)
}

/// Shared startup/refresh path: discover before rebuilding machine-local managed files.
fn sync_bot_records_from_root(
    root: &Path,
    existing: &[BotRecord],
) -> (Vec<BotRecord>, Vec<String>) {
    let mut errors = Vec::new();
    if root.exists()
        && let Err(err) = ensure_bots_root_gitignore(root)
    {
        errors.push(format!("Bot .gitignore: {err}"));
    }
    let records = merge_discovered_bots(existing, &discover_bots_in_root(root));
    for rec in &records {
        if let Err(err) = ensure_bot_home(root, rec) {
            errors.push(format!("Bot {}: {err}", rec.id));
        }
    }
    (records, errors)
}

#[derive(Clone, Copy)]
enum FolderPurpose {
    Project,
    BotWorkspace,
    BotsRoot,
}

fn ensure_bot_workspace(root: &Path, rec: &BotRecord) -> BotHomePaths {
    ensure_bot_home(root, rec).unwrap_or_else(|_| {
        let paths = BotHomePaths::from_record(root, rec);
        let _ = std::fs::create_dir_all(&paths.home_dir);
        paths
    })
}

fn bot_session_context(
    root: &Path,
    rec: &BotRecord,
    snapshot: Option<&RuntimeSnapshot>,
) -> Option<String> {
    let paths = ensure_bot_workspace(root, rec);
    build_bot_context_with_workspaces(
        &paths,
        &rec.system_prompt,
        None,
        rec.memory_enabled,
        snapshot,
    )
}

fn open_dir_in_os(dir: &Path) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(dir).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(dir).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
    }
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

impl SessionTabId {
    fn matches(&self, worktree: &Path, backend_key: &str, session_id: &str) -> bool {
        self.worktree == worktree
            && self.backend_key == backend_key
            && self.session_id == session_id
    }
}

struct DispatchSourceTab {
    bot_id: String,
    worktree: PathBuf,
    backend_key: String,
    session_id: String,
}

fn resolve_dispatch_source_tab<'a>(
    target: Option<&DispatchSourceTab>,
    bot_id: &str,
    sessions: &'a [ShellAgentSession],
) -> Option<&'a ShellAgentSession> {
    let target = target.filter(|t| t.bot_id == bot_id)?;
    sessions.iter().find(|s| {
        s.bot_id.as_deref() == Some(bot_id)
            && s.id == target.session_id
            && s.worktree == target.worktree
            && s.backend_key == target.backend_key
    })
}

fn compute_temp_worktrees(
    dispatches: &[winc_ade_runtime::DispatchRecord],
) -> BTreeMap<PathBuf, TempWorktreeMeta> {
    let mut map = BTreeMap::new();
    let mut bot_updated_at = BTreeMap::new();
    for d in dispatches {
        if d.worktree.as_os_str().is_empty() || draw::same_path(&d.worktree, &d.repo) {
            continue;
        }
        let meta = map
            .entry(d.worktree.clone())
            .or_insert_with(|| TempWorktreeMeta {
                repo: d.repo.clone(),
                from_bot: None,
            });
        if let Some(bot_id) = d
            .from_bot
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            && bot_updated_at
                .get(&d.worktree)
                .is_none_or(|&ts| d.updated_at > ts)
        {
            meta.from_bot = Some(bot_id.to_owned());
            bot_updated_at.insert(d.worktree.clone(), d.updated_at);
        }
    }
    map
}

#[allow(clippy::too_many_arguments)]
fn evaluate_temp_worktree_actions(
    temp_worktrees: &BTreeMap<PathBuf, TempWorktreeMeta>,
    dispatches: &[winc_ade_runtime::DispatchRecord],
    runtime_sessions: &[winc_ade_runtime::SessionRecord],
    live_sessions: &[ShellAgentSession],
    visible_worktrees: &BTreeMap<PathBuf, Vec<PathBuf>>,
    last_interaction_at: &BTreeMap<PathBuf, u64>,
    delete_attempted_at: &BTreeMap<PathBuf, u64>,
    active_worktree: Option<&Path>,
    now: u64,
) -> Vec<TempWorktreeAction> {
    let mut actions = Vec::new();
    for (wt, meta) in temp_worktrees {
        let repo = &meta.repo;
        if active_worktree.is_some_and(|active| draw::same_path(active, wt)) {
            continue;
        }
        let mut has_active_dispatch = false;
        let mut last_activity = 0u64;
        for d in dispatches {
            if !draw::same_path(&d.worktree, wt) {
                continue;
            }
            if !matches!(
                d.status,
                winc_ade_runtime::DispatchStatus::Completed
                    | winc_ade_runtime::DispatchStatus::Failed
            ) {
                has_active_dispatch = true;
                break;
            }
            last_activity = last_activity.max(d.updated_at);
        }
        if has_active_dispatch {
            continue;
        }
        let has_live_activity = live_sessions
            .iter()
            .any(|s| draw::same_path(&s.worktree, wt) && (s.running || s.waiting));
        if has_live_activity {
            continue;
        }
        for s in runtime_sessions {
            if draw::same_path(&s.worktree_path, wt) {
                last_activity = last_activity.max(s.updated_at);
            }
        }
        for (path, &ts) in last_interaction_at {
            if draw::same_path(path, wt) {
                last_activity = last_activity.max(ts);
            }
        }
        if last_activity == 0 {
            continue;
        }
        let idle = now.saturating_sub(last_activity);
        if idle >= TEMP_WT_DELETE_SECS {
            let recently_attempted = delete_attempted_at.iter().any(|(p, &ts)| {
                draw::same_path(p, wt) && now.saturating_sub(ts) < TEMP_WT_DELETE_RETRY_SECS
            });
            if !recently_attempted {
                actions.push(TempWorktreeAction::Delete {
                    repo: repo.clone(),
                    worktree: wt.clone(),
                });
            }
        } else if idle >= TEMP_WT_HIDE_SECS {
            let is_visible = visible_worktrees
                .get(repo)
                .is_some_and(|list| list.iter().any(|p| draw::same_path(p, wt)));
            if is_visible {
                actions.push(TempWorktreeAction::Hide {
                    repo: repo.clone(),
                    worktree: wt.clone(),
                });
            }
        }
    }
    actions
}

fn pick_preferred_session<'a>(
    sessions: impl Iterator<Item = &'a ShellAgentSession>,
) -> Option<&'a ShellAgentSession> {
    sessions.max_by_key(|s| (s.active, s.selected_in_worktree, s.order))
}

fn compute_next_saved_tabs(
    live: &[ShellAgentSession],
    prev_saved: &[SavedAgentTab],
    seen_live_scopes: &mut BTreeSet<AgentScopeKey>,
    restored_scopes: &mut BTreeSet<AgentScopeKey>,
) -> Vec<SavedAgentTab> {
    let mut live_by_scope: BTreeMap<AgentScopeKey, Vec<SavedAgentTab>> = BTreeMap::new();
    for s in live {
        if s.id.is_empty() || s.id.starts_with("__pending__:") {
            continue;
        }
        let scope = (s.worktree.clone(), s.bot_id.clone());
        live_by_scope
            .entry(scope)
            .or_default()
            .push(SavedAgentTab {
                bot_id: s.bot_id.clone(),
                worktree: s.worktree.clone(),
                backend: backend_from_key(s.backend_key),
                session_id: s.id.clone(),
                title: s.title.clone(),
                active: s.selected_in_worktree,
                order: s.order,
            });
    }
    for scope in live_by_scope.keys() {
        seen_live_scopes.insert(scope.clone());
        restored_scopes.insert(scope.clone());
    }
    // 只更新本进程已出现过真实会话的 `(worktree, bot_id)` 作用域，避免同路径另一归属的持久化记录被清空。
    let mut next: Vec<SavedAgentTab> = prev_saved
        .iter()
        .filter(|t| !seen_live_scopes.contains(&(t.worktree.clone(), t.bot_id.clone())))
        .cloned()
        .collect();
    for (_scope, mut items) in live_by_scope {
        items.sort_by(|a, b| {
            a.order
                .cmp(&b.order)
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        next.extend(items);
    }
    next.sort_by(|a, b| {
        a.order
            .cmp(&b.order)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    next
}

fn merge_display_sessions(
    live: &[ShellAgentSession],
    saved_agent_tabs: &[SavedAgentTab],
    seen_live_scopes: &BTreeSet<AgentScopeKey>,
) -> Vec<ShellAgentSession> {
    let mut out = live.to_vec();
    for saved in saved_agent_tabs {
        if seen_live_scopes.contains(&(saved.worktree.clone(), saved.bot_id.clone())) {
            continue;
        }
        out.push(ShellAgentSession {
            bot_id: saved.bot_id.clone(),
            dispatch_id: None,
            worktree: saved.worktree.clone(),
            backend_key: saved.backend.key(),
            id: saved.session_id.clone(),
            title: saved.title.clone(),
            active: false,
            selected_in_worktree: saved.active,
            completed_at: None,
            running: false,
            waiting: false,
            failed: false,
            error_code: None,
            retry_at: None,
            order: saved.order,
        });
    }
    out
}

fn sync_visible_worktrees_from_snapshot(
    local: &mut BTreeMap<PathBuf, Vec<PathBuf>>,
    previous: &BTreeMap<PathBuf, Vec<PathBuf>>,
    current: &BTreeMap<PathBuf, Vec<PathBuf>>,
) {
    for (repo, saved_list) in current {
        match local.get_mut(repo) {
            None => {
                local.insert(repo.clone(), saved_list.clone());
            }
            Some(entry) => {
                if let Some(prev_list) = previous.get(repo) {
                    for path in saved_list {
                        if !prev_list.iter().any(|p| draw::same_path(p, path))
                            && !entry.iter().any(|p| draw::same_path(p, path))
                        {
                            entry.push(path.clone());
                        }
                    }
                }
            }
        }
    }
}

fn reconcile_refreshed_worktrees(
    visible_worktrees: &mut BTreeMap<PathBuf, Vec<PathBuf>>,
    repo: &PathBuf,
    prev_wts: Option<&[WorktreeRecord]>,
    current_wts: &[WorktreeRecord],
    sessions: &[SessionRecord],
) -> (bool, BTreeSet<PathBuf>, BTreeSet<PathBuf>) {
    let registered = |path: &PathBuf| {
        draw::same_path(path, repo) || current_wts.iter().any(|wt| draw::same_path(&wt.path, path))
    };
    let mut removed = BTreeSet::new();
    let mut added = BTreeSet::new();
    if let Some(old) = prev_wts {
        removed.extend(
            old.iter()
                .filter(|wt| !registered(&wt.path))
                .map(|wt| wt.path.clone()),
        );
    }
    let mut changed = false;
    if !visible_worktrees.contains_key(repo) {
        let mut list = vec![repo.clone()];
        for s in sessions {
            if draw::same_path(&s.project_root, repo)
                && !list.iter().any(|p| draw::same_path(p, &s.worktree_path))
            {
                list.push(s.worktree_path.clone());
            }
        }
        list.retain(registered);
        visible_worktrees.insert(repo.clone(), list);
        changed = true;
    } else if let Some(entry) = visible_worktrees.get_mut(repo) {
        let before = entry.len();
        entry.retain(|path| {
            if registered(path) {
                return true;
            }
            removed.insert(path.clone());
            false
        });
        if entry.len() != before {
            changed = true;
        }
        if let Some(old) = prev_wts {
            // 仅剩主工作树时 git.worktrees() 可能返回空列表，主仓库本身始终视为已存在。
            let was_registered = |path: &PathBuf| {
                draw::same_path(path, repo)
                    || old.iter().any(|prev| draw::same_path(&prev.path, path))
            };
            for wt in current_wts {
                if !was_registered(&wt.path) {
                    added.insert(wt.path.clone());
                    if !entry.iter().any(|p| draw::same_path(p, &wt.path)) {
                        entry.push(wt.path.clone());
                        changed = true;
                    }
                }
            }
        }
    }
    (changed, removed, added)
}

fn apply_refreshed_worktree_expansion(
    expanded_worktrees: &mut BTreeSet<PathBuf>,
    auto_expanded_running: &mut BTreeSet<PathBuf>,
    nav_tree_prefs: &nav_tree_prefs::NavTreePrefs,
    removed: &BTreeSet<PathBuf>,
    added: &BTreeSet<PathBuf>,
) {
    for path in removed {
        expanded_worktrees.retain(|p| !draw::same_path(p, path));
        auto_expanded_running.retain(|p| !draw::same_path(p, path));
    }
    for path in added {
        if nav_tree_prefs.worktree_expanded(path) == Some(true)
            && !expanded_worktrees.iter().any(|p| draw::same_path(p, path))
        {
            expanded_worktrees.insert(path.clone());
        }
    }
}

fn poll_host_dispatches_on(
    runtime: &mut RuntimeClient,
    active_host_dispatches: &mut BTreeMap<String, DispatchTrack>,
    live: &[ShellAgentSession],
) {
    let mut updates = Vec::new();
    for (dispatch_id, track) in active_host_dispatches.iter_mut() {
        if track.reported_terminal {
            continue;
        }
        let Some(session) = live
            .iter()
            .find(|s| s.dispatch_id.as_deref() == Some(dispatch_id.as_str()))
        else {
            continue;
        };
        if session.running {
            track.last_running = true;
        }
        let provider_id = (!session.id.starts_with("__pending__:")).then(|| session.id.clone());
        let from = track.from_bot.as_deref().unwrap_or("Bot");
        if session.failed && !track.last_failed {
            track.last_failed = true;
            track.reported_terminal = true;
            let error_code = session
                .error_code
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let retry_at = if error_code.as_deref() == Some("quota_exceeded") {
                session
                    .retry_at
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            } else {
                None
            };
            let summary = match (error_code.as_deref(), retry_at.as_deref()) {
                (Some("quota_exceeded"), Some(hint)) => {
                    format!(
                        "派工 {dispatch_id}（来自 {from}）执行失败（quota_exceeded，{hint} 恢复）：{}",
                        track.branch
                    )
                }
                (Some(code), _) => {
                    format!(
                        "派工 {dispatch_id}（来自 {from}）执行失败（{code}）：{}",
                        track.branch
                    )
                }
                (None, _) => format!(
                    "派工 {dispatch_id}（来自 {from}）执行失败：{}",
                    track.branch
                ),
            };
            updates.push((
                dispatch_id.clone(),
                winc_ade_runtime::DispatchStatus::Failed,
                summary,
                provider_id,
                error_code,
                retry_at,
            ));
        } else if track.last_running && !session.running && !session.waiting {
            track.reported_terminal = true;
            updates.push((
                dispatch_id.clone(),
                winc_ade_runtime::DispatchStatus::Completed,
                format!(
                    "派工 {dispatch_id}（来自 {from}）已完成，分支 {}",
                    track.branch
                ),
                provider_id,
                None,
                None,
            ));
        }
    }
    for (dispatch_id, status, summary, provider_session_id, error_code, retry_at) in updates {
        let _ = runtime.send(RuntimeCommand::UpdateDispatchStatus {
            dispatch_id,
            status,
            summary: Some(summary),
            provider_session_id,
            error_code,
            retry_at,
        });
    }
}

/// 当工作树出现运行中或等待中的会话时自动展开一次，且用户手动折叠后不会在同一轮运行期间被强行弹回。
fn sync_auto_expanded_worktrees(
    expanded_worktrees: &mut BTreeSet<PathBuf>,
    auto_expanded_running: &mut BTreeSet<PathBuf>,
    sessions: &[ShellAgentSession],
) {
    let active_worktrees: Vec<&Path> = sessions
        .iter()
        .filter(|s| s.bot_id.is_none() && (s.running || s.waiting))
        .map(|s| s.worktree.as_path())
        .collect();
    auto_expanded_running.retain(|wt| {
        active_worktrees
            .iter()
            .any(|active| draw::same_path(wt, active))
    });
    for wt in active_worktrees {
        if !auto_expanded_running
            .iter()
            .any(|seen| draw::same_path(seen, wt))
        {
            auto_expanded_running.insert(wt.to_path_buf());
            if !expanded_worktrees
                .iter()
                .any(|open| draw::same_path(open, wt))
            {
                expanded_worktrees.insert(wt.to_path_buf());
            }
        }
    }
}

fn collect_unread_inbox_ids(inbox: &[winc_ade_runtime::InboxItem]) -> Vec<String> {
    inbox
        .iter()
        .filter(|item| item.state == winc_ade_runtime::InboxState::Unread)
        .map(|item| item.id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_test_context(f: impl FnOnce(&mut HostContext<'_>)) {
        struct Clipboard;
        impl winc_app::shell::ShellClipboard for Clipboard {
            fn get_text(&mut self) -> Option<String> {
                None
            }
            fn set_text(&mut self, _: String) {}
        }
        let mut clipboard = Clipboard;
        let mut actions = winc_app::shell::HostActions::default();
        f(&mut HostContext {
            viewport: (1440.0, 900.0),
            scale_factor: 1.0,
            controls_left_inset: 0.0,
            controls_right_inset: 132.0,
            palette: &winc_theme::DARK,
            fonts: Default::default(),
            clipboard: &mut clipboard,
            agent_sessions: &[],
            agent_client_order: &[],
            agent_quotas: &[],
            editor_lock: None,
            git: Default::default(),
            proxy: None,
            actions: &mut actions,
        });
    }

    #[test]
    fn terminal_status_button_real_hit_switches_modes_and_passes_selected_cwd() {
        let mut shell = sync_test_shell();
        let bounds = Rect::new(0.0, 0.0, 1440.0, 900.0);
        let worktree = PathBuf::from("G:/repo/selected-worktree");
        shell.selected_project = Some(PathBuf::from("G:/repo"));
        shell.selected_worktree = Some(worktree.clone());
        let mut renderer =
            cpui_render::Renderer::offscreen(1440.0, 900.0, 1.0, winc_theme::DARK.frame_bg)
                .unwrap();
        let press = WindowEvent::MouseInput {
            device_id: winit::event::DeviceId::dummy(),
            state: ElementState::Pressed,
            button: MouseButton::Left,
        };
        with_test_context(|ctx| {
            for start in [
                RightPaneMode::Tools,
                RightPaneMode::BotPanel,
                RightPaneMode::Terminal,
                RightPaneMode::Review,
                RightPaneMode::FullscreenEditor,
            ] {
                shell.right_mode = start;
                shell.diff_open = start != RightPaneMode::Terminal;
                shell.focus = FocusTarget::Search;
                renderer.draw(|frame| shell.draw(ctx, frame, bounds));
                let button = shell
                    .last_hits
                    .iter()
                    .find(|h| h.target == HitTarget::ToggleTerminal)
                    .unwrap()
                    .rect;
                assert!(button.x > bounds.w - 50.0);
                shell.hover = (button.x + 5.0, button.y + 5.0);
                shell.on_window_event(ctx, &press);
                assert_eq!(shell.right_mode, RightPaneMode::Terminal);
                assert_eq!(
                    ctx.actions.open_terminal.take().unwrap().cwd,
                    Some(worktree.clone())
                );
                let meta = shell.frame_meta(ctx.viewport);
                assert!(meta.tools_terminal_content);
                assert_eq!(shell.focus, FocusTarget::None);
                assert!(meta.ime_cursor.is_none());
                assert!(!meta.tools_shell_content);
                assert!(meta.tools_rect.is_some());
                assert!(meta.editor_rect.is_none());
                shell.on_window_event(ctx, &press);
                assert!(!shell.diff_open);
                assert!(!shell.frame_meta(ctx.viewport).tools_terminal_content);
                assert!(ctx.actions.open_terminal.is_none());
            }
            shell.on_terminal_toggled(ctx);
            shell.on_tools_tab_clicked(ctx, ShellToolsView::Search);
            assert_eq!(shell.right_mode, RightPaneMode::Tools);
            shell.on_terminal_toggled(ctx);
            shell.on_bot_tab_clicked(ctx);
            assert_eq!(shell.right_mode, RightPaneMode::Tools);
            assert!(shell.frame_meta(ctx.viewport).tools_agent_content);
            shell.on_terminal_toggled(ctx);
            shell.on_file_opened(ctx, ShellFileOpenSource::Tools);
            assert_eq!(shell.right_mode, RightPaneMode::FullscreenEditor);
            assert!(!shell.frame_meta(ctx.viewport).tools_terminal_content);
        });
    }

    #[test]
    fn rendered_mode_button_switches_editor_and_review_back_to_same_workspace() {
        for (width, bot_context, tools_open) in [
            (1440.0, false, true),
            (1440.0, false, false),
            (1440.0, true, true),
            (640.0, false, true),
        ] {
            let mut shell = sync_test_shell();
            let worktree = PathBuf::from("/worktree");
            shell.selected_worktree = Some(worktree.clone());
            let agent_mode = if bot_context {
                let bot = BotRecord {
                    id: "bot-1".into(),
                    name: "Bot".into(),
                    avatar: None,
                    color: None,
                    backend: Backend::Codex,
                    workspace_dir: None,
                    system_prompt: String::new(),
                    memory_enabled: false,
                    sessions: vec![],
                    created_at: 0,
                };
                shell.active_bot_id = Some(bot.id.clone());
                shell.bot_records.push(bot);
                RightPaneMode::BotPanel
            } else {
                RightPaneMode::Tools
            };
            shell.right_mode = agent_mode;
            shell.diff_open = tools_open;
            let bounds = Rect::new(0.0, 0.0, width, 640.0);
            let mut renderer =
                cpui_render::Renderer::offscreen(width, bounds.h, 1.0, winc_theme::DARK.frame_bg)
                    .expect("offscreen renderer");
            with_test_context(|ctx| {
                ctx.viewport = (width, bounds.h);
                let press = WindowEvent::MouseInput {
                    device_id: winit::event::DeviceId::dummy(),
                    state: ElementState::Pressed,
                    button: MouseButton::Left,
                };
                let mut click_mode_button =
                    |shell: &mut WincAdeShell, ctx: &mut HostContext<'_>| {
                        assert!(renderer.draw(|frame| {
                            shell.draw(ctx, frame, bounds);
                            shell.draw_overlay(ctx, frame, bounds);
                        }));
                        let meta = shell.frame_meta(ctx.viewport);
                        let button = meta.mode_switch_rect.expect("rendered mode button");
                        if let Some(editor_rect) = meta.editor_rect {
                            let header_y = editor_rect.y - 30.0;
                            assert_eq!(
                                button.y,
                                header_y + (30.0 - winc_theme::BUTTON_SMALL) * 0.5
                            );
                        } else if let Some(agent_rect) = meta.agent_rect {
                            let tab_y = agent_rect.y
                                + (winc_theme::TOP_BAR - winc_theme::BUTTON_SMALL) * 0.5;
                            assert_eq!(button.y, tab_y);
                        }
                        assert!(meta.caption_exclude_rects.contains(&button));
                        assert!(button.right() < width - ctx.controls_right_inset);
                        assert_eq!(
                            shell
                                .last_hits
                                .iter()
                                .filter(|hit| { matches!(hit.target, HitTarget::ToggleEditorMode) })
                                .count(),
                            1
                        );
                        let cursor = WindowEvent::CursorMoved {
                            device_id: winit::event::DeviceId::dummy(),
                            position: winit::dpi::PhysicalPosition::new(
                                f64::from(button.x + button.w * 0.5),
                                f64::from(button.y + button.h * 0.5),
                            ),
                        };
                        shell.on_window_event(ctx, &cursor);
                        ctx.actions.agent_action = None;
                        assert!(matches!(
                            shell.on_window_event(ctx, &press),
                            EventFlow::Handled
                        ));
                    };

                click_mode_button(&mut shell, ctx);
                assert_eq!(shell.right_mode, RightPaneMode::FullscreenEditor);
                let meta = shell.frame_meta(ctx.viewport);
                assert!(meta.agent_rect.is_none());
                assert!(meta.editor_rect.is_some());
                assert_eq!(meta.tools_shell_content, bot_context);
                assert!(matches!(
                    ctx.actions.agent_action,
                    Some(ShellAgentAction::Blur)
                ));

                shell.on_review_empty(ctx);
                assert_eq!(shell.right_mode, RightPaneMode::FullscreenEditor);
                click_mode_button(&mut shell, ctx);
                assert_eq!(shell.right_mode, agent_mode);
                assert!(shell.frame_meta(ctx.viewport).agent_rect.is_some());
                assert!(ctx.actions.agent_action.is_none());
                assert_eq!(shell.diff_open, tools_open);

                shell.on_file_opened(ctx, ShellFileOpenSource::Agent);
                assert_eq!(shell.right_mode, RightPaneMode::Review);
                click_mode_button(&mut shell, ctx);
                assert_eq!(shell.right_mode, agent_mode);
                assert!(ctx.actions.agent_action.is_none());
                assert_eq!(shell.selected_worktree.as_ref(), Some(&worktree));
                assert_eq!(shell.active_bot_id.is_some(), bot_context);
                assert_eq!(shell.diff_open, tools_open);

                shell.on_file_opened(ctx, ShellFileOpenSource::Tools);
                assert_eq!(shell.right_mode, RightPaneMode::FullscreenEditor);
                click_mode_button(&mut shell, ctx);
                assert_eq!(shell.right_mode, agent_mode);
                assert!(ctx.actions.agent_action.is_none());
            });
        }
    }

    #[test]
    fn fullscreen_editor_keeps_layout_and_context_tabs_through_host_callbacks() {
        let mut shell = sync_test_shell();
        shell.selected_worktree = Some(PathBuf::from("/worktree"));
        shell.last_layout.bounds = Rect::new(0.0, 0.0, 1440.0, 900.0);
        shell.bot_records.push(BotRecord {
            id: "bot-1".into(),
            name: "Bot".into(),
            avatar: None,
            color: None,
            backend: Backend::Codex,
            workspace_dir: None,
            system_prompt: String::new(),
            memory_enabled: false,
            sessions: vec![],
            created_at: 0,
        });
        with_test_context(|ctx| {
            shell.handle_hit(HitTarget::ToggleEditorMode, ctx);
            for view in [
                ShellToolsView::Files,
                ShellToolsView::Search,
                ShellToolsView::Commit,
            ] {
                shell.on_tools_collapsed(ctx);
                assert!(shell.frame_meta(ctx.viewport).tools_rect.is_none());
                shell.on_tools_tab_clicked(ctx, view);
                let meta = shell.frame_meta(ctx.viewport);
                assert!(meta.agent_rect.is_none());
                assert!(meta.editor_rect.is_some());
                assert!(meta.tools_rect.is_some());
                assert_eq!(ctx.actions.switch_tools_view, Some(view));
            }

            shell.set_active_bot_id(Some("bot-1".into()));
            shell.on_tools_tab_clicked(ctx, ShellToolsView::Search);
            shell.on_tools_collapsed(ctx);
            shell.on_bot_tab_clicked(ctx);
            let meta = shell.frame_meta(ctx.viewport);
            assert!(meta.agent_rect.is_none());
            assert!(meta.editor_rect.is_some());
            assert!(meta.tools_rect.is_some());
            assert!(meta.tools_shell_content);
            assert_eq!(shell.bot_right_tab, None);
            assert_eq!(shell.worktree_right_tab, ShellToolsView::Commit);
            shell.handle_hit(HitTarget::ToggleEditorMode, ctx);
            assert_eq!(shell.right_mode, RightPaneMode::BotPanel);
            assert!(shell.frame_meta(ctx.viewport).agent_rect.is_some());

            shell.handle_hit(HitTarget::ToggleEditorMode, ctx);
            shell.on_tools_tab_clicked(ctx, ShellToolsView::Files);
            assert_eq!(shell.right_mode, RightPaneMode::FullscreenEditor);
            shell.handle_hit(HitTarget::ToggleEditorMode, ctx);
            assert_eq!(shell.right_mode, RightPaneMode::Tools);
            assert_eq!(shell.bot_right_tab, Some(ShellToolsView::Files));
            assert_eq!(shell.worktree_right_tab, ShellToolsView::Commit);
        });
    }

    #[test]
    fn shared_tools_real_callbacks_and_bot_details_survive_same_owner_refresh() {
        use winc_app::shell::ShellToolsView;
        let mut shell = sync_test_shell();
        shell.bot_records = vec![BotRecord {
            id: "a".into(),
            name: "Bot A".into(),
            avatar: None,
            color: None,
            backend: Backend::Antigravity,
            workspace_dir: None,
            system_prompt: String::new(),
            memory_enabled: false,
            sessions: vec![],
            created_at: 0,
        }];
        shell.set_active_bot_id(Some("a".into()));
        shell.last_layout.bounds = Rect::new(0.0, 0.0, 1440.0, 900.0);
        shell.bot_records.push(BotRecord {
            id: "a".into(),
            name: "Bot".into(),
            avatar: None,
            color: None,
            backend: Backend::Codex,
            workspace_dir: None,
            system_prompt: String::new(),
            memory_enabled: false,
            sessions: vec![],
            created_at: 0,
        });
        shell.active_bot_id = Some("a".into());
        with_test_context(|ctx| {
            for mode in [
                RightPaneMode::Tools,
                RightPaneMode::Review,
                RightPaneMode::FullscreenEditor,
                RightPaneMode::BotPanel,
                RightPaneMode::Terminal,
            ] {
                shell.right_mode = mode;
                shell.diff_open = false;
                shell.bot_panel_tab = BotPanelTab::Items;
                shell.on_bot_tab_clicked(ctx);
                assert_eq!(shell.bot_panel_tab, BotPanelTab::Overview);
                assert!(shell.diff_open);
                let meta = shell.frame_meta(ctx.viewport);
                assert!(meta.tools_shell_content);
                assert!(meta.tools_rect.is_some());
                for view in [
                    ShellToolsView::Files,
                    ShellToolsView::Search,
                    ShellToolsView::Commit,
                ] {
                    shell.on_tools_tab_clicked(ctx, view);
                    assert_eq!(
                        shell.right_mode,
                        if mode == RightPaneMode::FullscreenEditor {
                            mode
                        } else {
                            RightPaneMode::Tools
                        }
                    );
                    assert_eq!(ctx.actions.switch_tools_view, Some(view));
                    assert!(!shell.frame_meta(ctx.viewport).tools_shell_content);
                    shell.on_bot_tab_clicked(ctx);
                    assert_eq!(shell.bot_panel_tab, BotPanelTab::Overview);
                }
                shell.on_tools_collapsed(ctx);
                assert!(!shell.diff_open);
                assert!(shell.frame_meta(ctx.viewport).tools_rect.is_none());
            }
        });
        shell.active_bot_id = None;
        let sessions = [sample_session(
            Path::new("/home/a"),
            Some("a"),
            "s1",
            true,
            true,
            1,
        )];
        shell.follow_bot_session(&sessions);
        shell.bot_panel_tab = BotPanelTab::Files;
        shell.bot_panel_scroll = 25.0;
        shell.follow_bot_session(&sessions);
        assert_eq!(shell.bot_panel_tab, BotPanelTab::Files);
        assert_eq!(shell.bot_panel_scroll, 25.0);
        shell.set_active_bot_id(Some("b".into()));
        shell.follow_bot_session(&sessions);
        assert_eq!(
            shell.active_bot_id.as_deref(),
            Some("b"),
            "manual Bot selection must survive refresh"
        );
        let next = [sample_session(
            Path::new("/home/a"),
            Some("a"),
            "s2",
            true,
            true,
            2,
        )];
        shell.follow_bot_session(&next);
        assert_eq!(shell.active_bot_id.as_deref(), Some("a"));
        assert_eq!(shell.bot_panel_tab, BotPanelTab::Overview);
    }

    #[test]
    fn collect_unread_inbox_ids_only_returns_unread_items() {
        use winc_ade_runtime::{InboxItem, InboxKind, InboxState};

        let inbox: Vec<_> = [
            ("unread-1", InboxState::Unread),
            ("read", InboxState::Read),
            ("archived", InboxState::Archived),
            ("unread-2", InboxState::Unread),
        ]
        .into_iter()
        .map(|(id, state)| InboxItem {
            id: id.into(),
            kind: InboxKind::TurnCompleted,
            session_id: "session".into(),
            title: String::new(),
            summary: String::new(),
            request_id: None,
            state,
            created_at: 0,
        })
        .collect();

        assert_eq!(collect_unread_inbox_ids(&inbox), ["unread-1", "unread-2"]);
        assert!(collect_unread_inbox_ids(&inbox[1..3]).is_empty());
    }

    #[test]
    fn collect_unread_inbox_ids_empty_inbox() {
        assert!(collect_unread_inbox_ids(&[]).is_empty());
    }

    #[test]
    fn inbox_open_marks_clicked_item_read_and_switches_to_session() {
        use winc_ade_runtime::{BotItemKind, BotItemRequest, InboxState};

        let mut shell = sync_test_shell();
        shell.runtime = RuntimeClient::start_in_process(
            RuntimeConfig {
                state_path: None,
                host_managed_dispatch: true,
            },
            || {},
        );
        for title in ["first", "second"] {
            shell
                .runtime
                .send(RuntimeCommand::CreateBotItem(BotItemRequest {
                    from_bot: "dev".into(),
                    to_bot: "lead".into(),
                    worktree: None,
                    branch: None,
                    kind: BotItemKind::Plan,
                    title: title.into(),
                    note: "details".into(),
                }))
                .unwrap();
        }
        let until = Instant::now() + Duration::from_secs(5);
        while shell.runtime.snapshot().inbox.len() < 2 {
            assert!(Instant::now() < until, "timed out waiting for inbox items");
            std::thread::sleep(Duration::from_millis(10));
        }
        shell.snapshot = shell.runtime.snapshot();
        let target = shell.snapshot.inbox[0].clone();
        let other_id = shell.snapshot.inbox[1].id.clone();
        assert_eq!(target.state, InboxState::Unread);

        shell.view = MainView::Inbox;
        shell.main_scroll = 42.0;
        hit_action(
            &mut shell,
            HitTarget::InboxJumpSession {
                id: target.id.clone(),
                session_id: target.session_id.clone(),
            },
        );
        assert_eq!(shell.view, MainView::Session);
        assert_eq!(shell.main_scroll, 0.0);

        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let snap = shell.runtime.snapshot();
            let target_read = snap
                .inbox
                .iter()
                .any(|item| item.id == target.id && item.state == InboxState::Read);
            let other_unread = snap
                .inbox
                .iter()
                .any(|item| item.id == other_id && item.state == InboxState::Unread);
            if target_read && other_unread {
                break;
            }
            assert!(
                Instant::now() < until,
                "timed out waiting for MarkInboxRead"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        shell.runtime.shutdown();
    }

    fn sync_test_shell() -> WincAdeShell {
        let root = std::env::temp_dir().join(format!(
            "ade-sync-ui-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut snapshot = RuntimeSnapshot::default();
        snapshot.ui.bots_root = Some(root);
        snapshot.ui.bots_repo_url = Some("https://example.com/bots.git".into());
        snapshot.ui.bots_auto_sync = false;
        WincAdeShell::with_runtime_snapshot(AppWake::Noop, RuntimeClient::new(), snapshot)
    }

    fn hit_action(shell: &mut WincAdeShell, hit: HitTarget) -> Option<ShellAgentAction> {
        shell_action(shell, |shell, ctx| shell.handle_hit(hit, ctx))
    }

    fn shell_action(
        shell: &mut WincAdeShell,
        callback: impl FnOnce(&mut WincAdeShell, &mut HostContext<'_>),
    ) -> Option<ShellAgentAction> {
        shell_action_with_sessions(shell, &[], callback)
    }

    fn shell_action_with_sessions(
        shell: &mut WincAdeShell,
        sessions: &[ShellAgentSession],
        callback: impl FnOnce(&mut WincAdeShell, &mut HostContext<'_>),
    ) -> Option<ShellAgentAction> {
        struct Clipboard;
        impl winc_app::shell::ShellClipboard for Clipboard {
            fn get_text(&mut self) -> Option<String> {
                None
            }
            fn set_text(&mut self, _: String) {}
        }
        let mut clipboard = Clipboard;
        let mut actions = winc_app::shell::HostActions::default();
        callback(
            shell,
            &mut HostContext {
                viewport: (1200.0, 800.0),
                scale_factor: 1.0,
                controls_left_inset: 0.0,
                controls_right_inset: 0.0,
                palette: &winc_theme::DARK,
                fonts: Default::default(),
                clipboard: &mut clipboard,
                agent_sessions: sessions,
                agent_client_order: &[],
                agent_quotas: &[],
                editor_lock: None,
                git: Default::default(),
                proxy: None,
                actions: &mut actions,
            },
        );
        actions.agent_action
    }

    #[test]
    fn bot_and_ordinary_session_actions_keep_identity_and_directory_separate() {
        let mut shell = sync_test_shell();
        let project = PathBuf::from("G:/code/Winc");
        shell.selected_project = Some(project.clone());
        shell.bot_records = vec![BotRecord {
            id: "bot-2".into(),
            name: "Bot 2".into(),
            avatar: None,
            color: None,
            backend: Backend::Antigravity,
            workspace_dir: None,
            system_prompt: "private persona".into(),
            memory_enabled: true,
            sessions: vec![],
            created_at: 0,
        }];
        let home =
            BotHomePaths::from_record(&shell.active_bots_root(), &shell.bot_records[0]).working_dir;
        for hit in [
            HitTarget::OpenBot("bot-2".into()),
            HitTarget::AddBotSession("bot-2".into()),
        ] {
            let action = hit_action(&mut shell, hit).unwrap();
            assert!(matches!(action, ShellAgentAction::NewSession {
                path, bot_id: Some(id), system_prompt: Some(prompt), ..
            } if path == home && id == "bot-2" && prompt.contains("private persona")));

            let action = hit_action(
                &mut shell,
                HitTarget::NewSessionWithBackend(Backend::Antigravity),
            )
            .unwrap();
            assert!(matches!(action, ShellAgentAction::NewSession {
                path, bot_id: None, system_prompt: None, restore, ..
            } if path == project && restore.is_empty()));
            assert_eq!(shell.active_bot_id, None);
            assert_eq!(shell.selected_worktree.as_ref(), Some(&project));
        }
        let repo = shell.active_bots_root().join("repo");
        shell.bot_records[0].workspace_dir = Some(repo.clone());
        shell.bots = shell
            .bot_records
            .iter()
            .map(bot_entry_from_record)
            .collect();
        assert!(shell.bots[0].has_repository);
        let action = hit_action(&mut shell, HitTarget::AddBotSession("bot-2".into())).unwrap();
        assert!(matches!(action, ShellAgentAction::NewSession {
            path, system_prompt: Some(prompt), ..
        } if path == repo && prompt.contains("private persona")));
        assert_eq!(
            shell.bot_mentions()[0].workspace_binding,
            Some((repo, home.clone()))
        );
        hit_action(&mut shell, HitTarget::EditBot("bot-2".into()));
        hit_action(&mut shell, HitTarget::ClearBotFolder);
        assert!(shell.bot_records[0].workspace_dir.is_some());
        hit_action(&mut shell, HitTarget::ConfirmCreateBot);
        assert!(!shell.bots[0].has_repository);
        assert!(shell.bot_mentions()[0].workspace_binding.is_none());
        shell.selected_worktree = Some(home.clone());
        let action = shell_action(&mut shell, |shell, ctx| shell.on_resumed(ctx)).unwrap();
        assert!(matches!(action, ShellAgentAction::NewSession {
            path, bot_id: Some(id), ..
        } if path == home && id == "bot-2"));

        shell.saved_agent_tabs.push(SavedAgentTab {
            bot_id: Some("bot-2".into()),
            worktree: home.clone(),
            backend: Backend::Antigravity,
            session_id: "saved-bot".into(),
            title: "Bot".into(),
            active: true,
            order: 1,
        });
        shell.restored_scopes.remove(&(home.clone(), Some("bot-2".into())));
        let action = hit_action(&mut shell, HitTarget::OpenBot("bot-2".into())).unwrap();
        assert!(
            matches!(action, ShellAgentAction::RestoreTabs { bot_id: Some(id), path, tabs }
            if id == "bot-2" && path == home && tabs.len() == 1 && tabs[0].bot_id.as_deref() == Some("bot-2"))
        );
        let mut legacy = shell.saved_agent_tabs[0].clone();
        legacy.bot_id = None;
        legacy.session_id = "legacy-untagged".into();
        shell.saved_agent_tabs.push(legacy);
        shell.restored_scopes.remove(&(home.clone(), Some("bot-2".into())));
        assert_eq!(shell.take_saved_tabs(&home, Some("bot-2")).len(), 1);
        assert_eq!(shell.saved_agent_tabs.len(), 2, "leave saved data intact");
        assert!(
            hit_action(
                &mut shell,
                HitTarget::SelectAgentSession {
                    worktree: home.clone(),
                    backend_key: "antigravity".into(),
                    session_id: "legacy-untagged".into(),
                }
            )
            .is_none()
        );

        let linked = PathBuf::from("G:/code/Winc.worktrees/ordinary");
        shell
            .visible_worktrees
            .insert(project.clone(), vec![linked.clone()]);
        shell.selected_worktree = Some(linked.clone());
        assert!(
            matches!(hit_action(&mut shell, HitTarget::NewSessionWithBackend(Backend::Codex)),
            Some(ShellAgentAction::NewSession { path, bot_id: None, .. }) if path == linked)
        );
        assert!(matches!(shell.open_or_restore_worktree(project.clone()),
            ShellAgentAction::OpenWorktree { path, system_prompt: None, .. } if path == project));
        assert!(
            hit_action(
                &mut shell,
                HitTarget::NewSessionInWorktreeWithBackend {
                    repo: project.clone(),
                    worktree: home.clone(),
                    backend: Backend::Codex,
                }
            )
            .is_none()
        );
        assert!(hit_action(&mut shell, HitTarget::SelectWorktree(project, home)).is_none());
    }

    fn sync_draft(raw: &str) -> BotSyncModalDraft {
        let mut url = TextField::default();
        url.set_text(raw);
        BotSyncModalDraft {
            panel: Panel::default(),
            url,
            root: None,
            auto_sync: false,
            error: None,
        }
    }

    #[test]
    fn bot_sync_errors_have_actionable_chinese_messages() {
        for (error, expected) in [
            (BotSyncError::InvalidUrl("-bad".into()), "仓库地址无效"),
            (BotSyncError::DirectoryNotEmptyNotRepo, "目录非空"),
            (
                BotSyncError::RemoteMismatch {
                    current: "old".into(),
                    expected: "new".into(),
                },
                "仓库绑定不一致",
            ),
            (
                BotSyncError::SensitiveContent {
                    path: "secret.txt".into(),
                    reason: "token".into(),
                },
                "敏感内容",
            ),
            (BotSyncError::Conflict("rebase".into()), "手动解决"),
            (
                BotSyncError::GitFailed {
                    op: "pull",
                    detail: "offline".into(),
                },
                "系统凭据",
            ),
        ] {
            let message = format_bot_sync_error(&error);
            assert!(message.contains(expected), "{message}");
            assert!(!message.contains("BotSyncError"));
        }
        assert!(
            format_bot_sync_error(&BotSyncError::SensitiveContent {
                path: "secret.txt".into(),
                reason: "token".into()
            })
            .contains("secret.txt")
        );
    }

    #[test]
    fn bot_sync_draft_validates_and_normalizes_urls() {
        assert_eq!(sync_draft("   ").validated_url(), Ok(None));
        for raw in [
            "-bad",
            "ftp://example.com/bots",
            "https://",
            "https://token@example.com/bots.git",
            "ssh://git:password@example.com/bots.git",
            "https://example.com/bots.git?token=secret",
        ] {
            assert!(sync_draft(raw).validated_url().is_err(), "{raw}");
        }
        for raw in [
            "https://example.com/bots.git",
            "git@example.com:bots.git",
            "file:///tmp/bots.git",
        ] {
            assert_eq!(
                sync_draft(&format!("  {raw}  ")).validated_url(),
                Ok(Some(raw.into()))
            );
        }
        let mut shell = sync_test_shell();
        let before = shell.current_ui_prefs();
        shell.bot_sync_modal = Some(sync_draft("-bad"));
        shell.save_bot_sync_modal();
        assert!(shell.bot_sync_modal.as_ref().unwrap().error.is_some());
        assert_eq!(shell.current_ui_prefs(), before);
        assert!(!shell.bot_sync_in_flight);
    }

    #[test]
    fn current_ui_prefs_carries_all_bot_sync_settings() {
        let shell = sync_test_shell();
        let prefs = shell.current_ui_prefs();
        assert_eq!(prefs.bots_root, shell.bots_root);
        assert_eq!(
            prefs.bots_repo_url.as_deref(),
            Some("https://example.com/bots.git")
        );
        assert!(!prefs.bots_auto_sync);
        assert_eq!(prefs, shell.snapshot.ui);
        assert!(
            !shell.active_bots_root().exists(),
            "startup must preserve an empty clone destination"
        );
    }

    #[test]
    fn saving_empty_url_uses_local_mode_and_persists_settings() {
        let mut shell = sync_test_shell();
        let root = shell.active_bots_root();
        let mut draft = sync_draft("   ");
        draft.root = Some(root.clone());
        draft.auto_sync = true;
        shell.bot_sync_modal = Some(draft);
        shell.save_bot_sync_modal();
        assert!(shell.bot_sync_modal.is_none());
        assert_eq!(shell.bots_root, Some(root));
        assert!(shell.bots_repo_url.is_none());
        assert!(shell.bots_auto_sync);
        assert!(!shell.bot_sync_in_flight);
        assert_eq!(shell.current_ui_prefs(), shell.snapshot.ui);
        assert_eq!(shell.bot_sync_status.as_deref(), Some("本地共享目录模式"));
    }

    #[test]
    fn bots_folder_pick_only_changes_open_draft() {
        let mut shell = sync_test_shell();
        let before = shell.current_ui_prefs();
        shell.pending_folder = Some(FolderPurpose::BotsRoot);
        shell.bot_sync_modal = Some(sync_draft(""));
        assert!(shell.accept_bots_folder(Some(Path::new("picked-bots"))));
        assert_eq!(
            shell.bot_sync_modal.as_ref().unwrap().root,
            Some(PathBuf::from("picked-bots"))
        );
        assert_eq!(shell.current_ui_prefs(), before);
        assert_eq!(shell.snapshot.ui, before);
        shell.pending_folder = Some(FolderPurpose::BotsRoot);
        assert!(shell.accept_bots_folder(None));
        assert_eq!(
            shell.bot_sync_modal.as_ref().unwrap().root,
            Some(PathBuf::from("picked-bots"))
        );
        shell.bot_sync_modal = None;
        shell.pending_folder = Some(FolderPurpose::BotsRoot);
        assert!(shell.accept_bots_folder(Some(Path::new("late-result"))));
        shell.pending_folder = Some(FolderPurpose::Project);
        assert!(!shell.accept_bots_folder(Some(Path::new("project"))));
        assert!(matches!(shell.pending_folder, Some(FolderPurpose::Project)));
        assert_eq!(shell.current_ui_prefs(), before);
    }

    #[test]
    fn saving_sync_settings_while_busy_preserves_draft_and_preferences() {
        let mut shell = sync_test_shell();
        let before = shell.current_ui_prefs();
        shell.bot_sync_modal = Some(sync_draft("https://example.com/other.git"));
        shell.bot_sync_in_flight = true;
        shell.save_bot_sync_modal();
        assert!(shell.bot_sync_modal.is_some());
        assert_eq!(shell.current_ui_prefs(), before);
    }

    #[test]
    fn automatic_bot_sync_respects_disabled_busy_and_throttle() {
        let mut shell = sync_test_shell();
        shell.maybe_auto_sync_bots();
        assert!(!shell.bot_sync_in_flight);
        shell.bots_auto_sync = true;
        shell.bot_sync_last_started = Some(Instant::now());
        shell.bot_sync_dirty = true;
        shell.maybe_auto_sync_bots();
        assert!(!shell.bot_sync_in_flight);
        assert!(
            shell.bot_sync_dirty,
            "throttling must keep unsynced edits queued"
        );
        shell.bot_sync_in_flight = true;
        shell.bot_sync_last_started = None;
        shell.maybe_auto_sync_bots();
        assert!(shell.bot_sync_rx.try_recv().is_err());
    }

    #[test]
    fn bot_sync_completion_reports_failures_and_clears_busy_state() {
        let mut shell = sync_test_shell();
        shell.bot_sync_in_flight = true;
        shell.start_bot_sync(); // A repeated click must not start another task.
        assert!(shell.bot_sync_rx.try_recv().is_err());
        shell
            .bot_sync_tx
            .send(BotSyncResult {
                root: shell.active_bots_root(),
                url: shell.bots_repo_url.clone().unwrap(),
                result: Err(BotSyncError::Conflict("test".into())),
            })
            .unwrap();
        assert!(shell.drain_bot_sync());
        assert!(!shell.bot_sync_in_flight);
        assert!(shell.bot_sync_status.as_ref().unwrap().contains("冲突"));
        assert_eq!(shell.runtime_notices.last(), shell.bot_sync_status.as_ref());
        assert!(!shell.drain_bot_sync());
    }

    fn wait_for_real_sync_result(shell: &mut WincAdeShell) {
        let result = shell
            .bot_sync_rx
            .recv_timeout(Duration::from_secs(60))
            .expect("background sync must report completion");
        shell.bot_sync_tx.send(result).unwrap();
        assert!(shell.drain_bot_sync());
    }

    #[test]
    fn modal_refresh_syncs_repo_with_auto_sync_off_and_reports_real_failure() {
        let mut shell = sync_test_shell();
        let missing = shell.active_bots_root().with_extension("missing-remote");
        shell.bots_repo_url = Some(format!(
            "file:///{}",
            missing.display().to_string().replace('\\', "/")
        ));
        assert_eq!(shell.bot_sync_view_text().1, "尚未同步");
        assert_eq!(shell.bot_sync_view_text().2, "尚未同步");
        // Open the window from the header icon, then click refresh inside the modal.
        hit_action(&mut shell, HitTarget::PickBotsRoot);
        assert!(shell.bot_sync_modal.is_some());
        shell.last_hits = vec![HitRegion {
            rect: Rect::new(0.0, 0.0, 10.0, 10.0),
            target: HitTarget::RefreshBotsFromRoot,
        }];
        shell.hover = (5.0, 5.0);
        let press = WindowEvent::MouseInput {
            device_id: winit::event::DeviceId::dummy(),
            state: ElementState::Pressed,
            button: MouseButton::Left,
        };
        shell_action(&mut shell, |shell, ctx| {
            shell.on_window_event(ctx, &press);
        });
        assert!(shell.bot_sync_in_flight, "modal refresh must start a sync");
        assert!(!shell.bots_auto_sync);
        assert_eq!(shell.bot_sync_view_text().1, "同步中...");
        hit_action(&mut shell, HitTarget::RefreshBotsFromRoot);
        wait_for_real_sync_result(&mut shell);
        assert!(
            shell.bot_sync_rx.try_recv().is_err(),
            "a second click while busy must not start another sync"
        );
        assert!(!shell.bot_sync_in_flight);
        assert!(shell.bot_sync_modal.is_some(), "window stays open");
        assert_eq!(shell.bot_sync_phase, BotSyncPhase::Failed);
        assert!(shell.bot_sync_last_success.is_none());
        assert_eq!(shell.bot_sync_view_text().1, "同步失败");
        assert_eq!(shell.bot_sync_view_text().2, "尚未同步");
    }

    #[test]
    fn stale_sync_result_from_previous_config_is_not_reported_as_success() {
        let mut shell = sync_test_shell();
        let old_url = shell.bots_repo_url.clone().unwrap();
        let old_root = shell.active_bots_root();
        shell.bot_sync_phase = BotSyncPhase::Succeeded;
        shell.bot_sync_last_success = Some(SystemTime::now());
        shell.bots_repo_url = Some("https://example.com/new.git".into());
        shell.bot_sync_phase = BotSyncPhase::Idle;
        shell.bot_sync_last_success = None;
        shell
            .bot_sync_tx
            .send(BotSyncResult {
                root: old_root,
                url: old_url,
                result: Ok(BotSyncOutcome {
                    cloned: false,
                    pulled: true,
                    committed: false,
                    pushed: false,
                    message: String::new(),
                }),
            })
            .unwrap();
        assert!(shell.drain_bot_sync());
        assert_eq!(shell.bot_sync_phase, BotSyncPhase::Idle);
        assert!(shell.bot_sync_last_success.is_none());
        assert!(shell.bot_sync_status.as_ref().unwrap().contains("旧配置"));
    }

    #[test]
    fn changing_sync_config_clears_previous_success_and_local_scan_records_time() {
        let mut shell = sync_test_shell();
        shell.bot_sync_phase = BotSyncPhase::Succeeded;
        shell.bot_sync_last_success = Some(SystemTime::now() - Duration::from_secs(600));
        let missing = shell.active_bots_root().with_extension("other-remote");
        let mut draft = sync_draft(&format!(
            "file:///{}",
            missing.display().to_string().replace('\\', "/")
        ));
        draft.root = shell.bots_root.clone();
        shell.bot_sync_modal = Some(draft);
        shell.save_bot_sync_modal();
        assert!(shell.bot_sync_in_flight);
        assert!(
            shell.bot_sync_last_success.is_none(),
            "new repo starts unsynced"
        );
        assert_eq!(shell.bot_sync_view_text().2, "尚未同步");
        wait_for_real_sync_result(&mut shell);
        assert_eq!(shell.bot_sync_phase, BotSyncPhase::Failed);

        let mut draft = sync_draft("");
        draft.root = shell.bots_root.clone();
        shell.bot_sync_modal = Some(draft);
        shell.save_bot_sync_modal();
        assert!(shell.bots_repo_url.is_none());
        assert_eq!(shell.bot_sync_phase, BotSyncPhase::Succeeded);
        let (policy, phase, last, label) = shell.bot_sync_view_text();
        assert!(policy.contains("本地共享目录"));
        assert_eq!(phase, "扫描完成");
        assert_eq!(last, "刚刚", "old 10-minute success must be replaced");
        assert_eq!(label, "立即扫描");
        // Manual scan via the shared refresh target also records completion.
        shell.bot_sync_last_success = None;
        hit_action(&mut shell, HitTarget::RefreshBotsFromRoot);
        assert!(shell.bot_sync_last_success.is_some());
        assert!(!shell.bot_sync_in_flight);
    }

    #[test]
    fn worktree_agent_tab_opens_event_stream_and_switches_back_to_tools() {
        let mut shell = sync_test_shell();
        shell.bot_records = vec![BotRecord {
            id: "a".into(),
            name: "Bot A".into(),
            avatar: None,
            color: None,
            backend: Backend::Antigravity,
            workspace_dir: None,
            system_prompt: String::new(),
            memory_enabled: false,
            sessions: vec![],
            created_at: 0,
        }];
        shell.set_active_bot_id(None);
        shell.last_layout.bounds = Rect::new(0.0, 0.0, 1440.0, 900.0);
        with_test_context(|ctx| {
            shell.diff_open = false;
            shell.on_bot_tab_clicked(ctx);
            assert!(shell.diff_open);
            assert_eq!(shell.right_mode, RightPaneMode::Tools);
            assert!(shell.worktree_agent_tab);
            let meta = shell.frame_meta(ctx.viewport);
            assert!(meta.tools_agent_content);
            assert!(!meta.tools_shell_content);
            assert!(meta.tools_rect.is_some());

            // Opening a file from the event stream enters editor mode without switching back to Files.
            shell.on_file_opened(ctx, ShellFileOpenSource::Tools);
            assert_eq!(shell.right_mode, RightPaneMode::FullscreenEditor);
            assert!(shell.frame_meta(ctx.viewport).tools_agent_content);

            // Switching to a left-group tool tab clears the agent event stream flag.
            shell.on_tools_tab_clicked(ctx, ShellToolsView::Commit);
            assert!(!shell.worktree_agent_tab);
            assert!(!shell.frame_meta(ctx.viewport).tools_agent_content);
            assert_eq!(ctx.actions.switch_tools_view, Some(ShellToolsView::Commit));

            // Re-open agent event stream, switch to Bot context, then back to Workspace.
            shell.on_bot_tab_clicked(ctx);
            assert!(shell.frame_meta(ctx.viewport).tools_agent_content);
            shell.set_active_bot_id(Some("a".to_owned()));
            let bot_meta = shell.frame_meta(ctx.viewport);
            assert!(!bot_meta.tools_agent_content);
            assert!(bot_meta.tools_bot_context);
            shell.set_active_bot_id(None);
            assert!(shell.frame_meta(ctx.viewport).tools_agent_content);
            assert_eq!(shell.pending_right_tab_sync, None);
        });
    }

    #[test]
    fn bot_tab_callback_selection_opens_from_every_right_mode_and_is_idempotent() {
        for initial in [
            RightPaneMode::Tools,
            RightPaneMode::Review,
            RightPaneMode::FullscreenEditor,
            RightPaneMode::BotPanel,
            RightPaneMode::Terminal,
        ] {
            for initially_open in [false, true] {
                let mut mode = initial;
                let mut open = initially_open;
                let mut actions = winc_app::shell::HostActions::default();
                for _ in 0..2 {
                    select_right_tab(&mut mode, &mut open, None, &mut actions);
                    let expected = if initial == RightPaneMode::FullscreenEditor {
                        initial
                    } else {
                        RightPaneMode::BotPanel
                    };
                    assert_eq!(mode, expected);
                    assert!(open);
                    assert!(actions.request_redraw);
                    assert_eq!(actions.switch_tools_view, None);
                    actions.request_redraw = false;
                }
            }
        }
    }

    #[test]
    fn select_tools_view_returns_to_each_classic_tab_and_keeps_pane_open() {
        use winc_app::shell::{HostActions, ShellToolsView};
        for view in [
            ShellToolsView::Files,
            ShellToolsView::Search,
            ShellToolsView::Commit,
        ] {
            for initially_open in [false, true] {
                let mut mode = RightPaneMode::BotPanel;
                let mut open = initially_open;
                let mut actions = HostActions::default();
                select_right_tab(&mut mode, &mut open, Some(view), &mut actions);
                assert_eq!(mode, RightPaneMode::Tools);
                assert!(open);
                assert!(actions.request_redraw);
                assert_eq!(actions.switch_tools_view, Some(view));
                select_right_tab(&mut mode, &mut open, None, &mut actions);
                assert_eq!(mode, RightPaneMode::BotPanel);
                assert_eq!(actions.switch_tools_view, None);
            }
        }
    }

    #[test]
    fn sync_bots_from_root_discovers_and_rebuilds_without_overwriting_local_workspace() {
        let root = std::env::temp_dir().join(format!(
            "ade-bots-sync-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("bot-1")).unwrap();
        std::fs::create_dir_all(root.join("bot-2")).unwrap();
        let raw = r#"{"id":"bot-1","name":"Shared","agent":"codex","workingDir":"missing-shared-workspace"}"#;
        std::fs::write(root.join("bot-1/bot.json"), raw).unwrap();
        std::fs::write(root.join("bot-2/bot.json"), r#"{"id":"bot-2","name":"New","agent":"codex","workingDir":"missing-other-machine-workspace"}"#).unwrap();
        let mut local = winc_ade_runtime::parse_bot_json(raw).unwrap();
        let local_workspace = root.join("local-workspace");
        local.workspace_dir = Some(local_workspace.clone());
        let (records, errors) = sync_bot_records_from_root(&root, &[local]);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(records.len(), 2);
        assert_eq!(
            records
                .iter()
                .find(|b| b.id == "bot-1")
                .unwrap()
                .workspace_dir
                .as_ref(),
            Some(&local_workspace)
        );
        assert!(
            records
                .iter()
                .find(|b| b.id == "bot-2")
                .unwrap()
                .workspace_dir
                .is_none()
        );
        assert!(root.join(".gitignore").is_file());
        for rec in &records {
            let paths = BotHomePaths::from_record(&root, rec);
            assert!(paths.agents_md.is_file());
            assert!(paths.claude_md.is_file());
            assert!(paths.home_dir.join(".agents/skills").exists());
            assert!(paths.home_dir.join(".claude/skills").exists());
        }
        assert_eq!(sync_bot_records_from_root(&root, &records).0, records);
        let absent = root.join("absent");
        assert!(sync_bot_records_from_root(&absent, &[]).0.is_empty());
        assert!(!absent.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    fn test_wt(path: &str, branch: &str) -> WorktreeRecord {
        WorktreeRecord {
            path: PathBuf::from(path),
            branch: Some(branch.to_owned()),
            oid: None,
            locked: false,
            prunable: false,
        }
    }

    #[test]
    fn background_completion_stays_until_visited_and_rearms() {
        let path = Path::new("repo");
        let done = Instant::now();
        let mut seen = BTreeMap::new();
        let mut tabs = [ShellAgentSession {
            worktree: path.to_owned(),
            bot_id: None,
            dispatch_id: None,
            backend_key: "codex",
            id: "thread".into(),
            title: String::new(),
            active: false,
            selected_in_worktree: false,
            running: false,
            waiting: false,
            failed: false,
            error_code: None,
            retry_at: None,
            order: 1,
            completed_at: None,
        }];
        assert!(unread_worktrees(&mut seen, &tabs, None).is_empty());
        tabs[0].completed_at = Some(done);
        assert!(unread_worktrees(&mut seen, &tabs, None).contains(path));
        assert!(unread_worktrees(&mut seen, &tabs, Some(Path::new("other"))).contains(path));
        tabs[0].active = true;
        assert!(unread_worktrees(&mut seen, &tabs, Some(path)).is_empty());
        tabs[0].active = false;
        assert!(unread_worktrees(&mut seen, &tabs, None).is_empty());
        tabs[0].completed_at = Some(done + Duration::from_secs(1));
        assert!(unread_worktrees(&mut seen, &tabs, None).contains(path));
        // Viewing one tab must not clear an older completion in another tab.
        let mut siblings = vec![tabs[0].clone(), tabs[0].clone()];
        siblings[0].active = true;
        siblings[1].id = "other-thread".into();
        siblings[1].completed_at = Some(done);
        assert!(unread_worktrees(&mut seen, &siblings, Some(path)).contains(path));
        siblings[0].active = false;
        siblings[1].active = true;
        assert!(unread_worktrees(&mut seen, &siblings, Some(path)).is_empty());
        tabs[0].bot_id = Some("bot".into());
        assert!(unread_worktrees(&mut seen, &tabs, None).is_empty());
    }

    #[test]
    fn bot_completion_stays_until_visited_and_rearms() {
        let done = Instant::now();
        let mut seen = BTreeMap::new();
        let mut tabs = [ShellAgentSession {
            worktree: PathBuf::from("shared"),
            bot_id: None,
            dispatch_id: None,
            backend_key: "codex",
            id: "thread".into(),
            title: String::new(),
            active: false,
            selected_in_worktree: false,
            running: false,
            waiting: false,
            failed: false,
            error_code: None,
            retry_at: None,
            order: 1,
            completed_at: Some(done),
        }];
        // 普通 worktree 会话（bot_id: None）不进入 unread_bots
        assert!(unread_bots(&mut seen, &tabs, None).is_empty());

        // 非活跃 Bot 完成进入未读
        tabs[0].bot_id = Some("bot-1".into());
        assert!(unread_bots(&mut seen, &tabs, None).contains("bot-1"));
        // 切换到其他 Bot 仍保持未读
        assert!(unread_bots(&mut seen, &tabs, Some("bot-2")).contains("bot-1"));
        // 切到该 Bot 清除未读
        tabs[0].active = true;
        assert!(unread_bots(&mut seen, &tabs, Some("bot-1")).is_empty());
        tabs[0].active = false;
        assert!(unread_bots(&mut seen, &tabs, None).is_empty());
        // 再次有更新的 completed_at 重新进入未读
        tabs[0].completed_at = Some(done + Duration::from_secs(1));
        assert!(unread_bots(&mut seen, &tabs, None).contains("bot-1"));
        let mut siblings = vec![tabs[0].clone(), tabs[0].clone()];
        siblings[0].active = true;
        siblings[1].id = "other-thread".into();
        siblings[1].completed_at = Some(done);
        assert!(unread_bots(&mut seen, &siblings, Some("bot-1")).contains("bot-1"));
        siblings[0].active = false;
        siblings[1].active = true;
        assert!(unread_bots(&mut seen, &siblings, Some("bot-1")).is_empty());
    }

    #[test]
    fn shell_options_isolate_from_classic_winc() {
        let opts = shell_options();
        assert_eq!(opts.title, "Krabo");
        assert_eq!(opts.title, APP_TITLE);
        assert_eq!(opts.app_id.as_deref(), Some(APP_USER_MODEL_ID));
        assert!(matches!(
            opts.instance_name.as_deref(),
            Some(INSTANCE_NAME | KRABO_INSTANCE_NAME)
        ));
        assert!(opts.skip_classic_restore);
    }

    #[test]
    fn shell_options_display_krabo_and_preserve_instance_locks() {
        assert_eq!(APP_TITLE, "Krabo");
        assert_eq!(KRABO_APP_TITLE, APP_TITLE);

        let legacy_opts = shell_options_for_executable(Some("winc-ade"));
        assert_eq!(legacy_opts.title, "Krabo");
        assert_eq!(legacy_opts.instance_name.as_deref(), Some(INSTANCE_NAME));
        assert_eq!(legacy_opts.app_id.as_deref(), Some(APP_USER_MODEL_ID));
        assert!(legacy_opts.skip_classic_restore);

        for stem in ["krabo", "KRABO", "Krabo"] {
            let krabo_opts = shell_options_for_executable(Some(stem));
            assert_eq!(krabo_opts.title, "Krabo");
            assert_eq!(
                krabo_opts.instance_name.as_deref(),
                Some(KRABO_INSTANCE_NAME)
            );
            assert_eq!(krabo_opts.app_id.as_deref(), Some(APP_USER_MODEL_ID));
            assert!(krabo_opts.skip_classic_restore);
        }

        let none_opts = shell_options_for_executable(None);
        assert_eq!(none_opts.title, "Krabo");
        assert_eq!(none_opts.instance_name.as_deref(), Some(INSTANCE_NAME));
        assert_eq!(none_opts.app_id.as_deref(), Some(APP_USER_MODEL_ID));
        assert!(none_opts.skip_classic_restore);
    }

    #[test]
    fn layout_collapses_diff_drawer_on_narrow_windows() {
        let wide = AdeLayout::compute(Rect::new(0.0, 0.0, 1280.0, 800.0), true);
        let diff = wide.diff.expect("wide window should show diff island");
        assert_eq!(wide.status_bar.h, winc_theme::STATUS_HEIGHT);
        assert_eq!(wide.nav.y, winc_theme::ISLAND_MARGIN);
        assert_eq!(wide.main.y, wide.nav.y);
        assert_eq!(diff.y, wide.nav.y);
        assert!(wide.main.x > wide.nav.right());
        assert!(diff.x > wide.main.right());
        assert!((wide.status_bar.y - wide.nav.bottom()).abs() < 0.01);

        let narrow = AdeLayout::compute(Rect::new(0.0, 0.0, 740.0, 600.0), true);
        assert!(narrow.diff.is_none());
        assert!((narrow.main.right() + winc_theme::ISLAND_MARGIN - 740.0).abs() < 0.01);

        let closed = AdeLayout::compute(Rect::new(0.0, 0.0, 1280.0, 800.0), false);
        assert!(closed.diff.is_none());
    }

    #[test]
    fn right_pane_modes_and_default_ratios() {
        let bounds = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        let tools = AdeLayout::compute_with_mode(bounds, true, RightPaneMode::Tools, None, None);
        assert!(tools.main_visible);
        assert!(tools.review.is_none());
        let tools_r = tools.diff.expect("tools mode shows right tools pane");
        // 默认比例 15% : 70% : 15%（允许 ISLAND_GAP 微差）。
        let total = tools.nav.w + tools.main.w + tools_r.w;
        assert!((tools.nav.w / total - 0.15).abs() < 0.01);
        assert!((tools.main.w / total - 0.70).abs() < 0.01);
        assert!((tools_r.w / total - 0.15).abs() < 0.01);

        // 自定义比例在窗口缩放后保持一致。
        let custom = AdeLayout::compute_with_mode(
            Rect::new(0.0, 0.0, 2200.0, 1080.0),
            true,
            RightPaneMode::Tools,
            Some(0.18),
            Some(0.22),
        );
        let custom_r = custom.diff.expect("custom tools pane");
        let custom_total = custom.nav.w + custom.main.w + custom_r.w;
        assert!((custom.nav.w / custom_total - 0.18).abs() < 0.01);
        assert!((custom_r.w / custom_total - 0.22).abs() < 0.01);

        let review =
            AdeLayout::compute_with_mode(bounds, true, RightPaneMode::Review, None, Some(0.22));
        assert!(review.main_visible);
        let rev_r = review.review.expect("review mode shows review pane");
        assert!(review.diff.is_none());
        // 审阅区默认与主工作区平分导航栏右侧空间（忽略常驻 right_ratio）。
        assert!((review.main.w - rev_r.w).abs() < 0.5);

        let restored =
            AdeLayout::compute_with_mode(bounds, true, RightPaneMode::Tools, None, Some(0.22));
        let restored_r = restored.diff.expect("closing review restores tools pane");
        let restored_total = restored.nav.w + restored.main.w + restored_r.w;
        assert!((restored_r.w / restored_total - 0.22).abs() < 0.01);

        let dragged_review = AdeLayout::compute_with_review_ratio(
            bounds,
            true,
            RightPaneMode::Review,
            None,
            Some(0.22),
            Some(0.35),
        );
        let dragged_r = dragged_review.review.expect("custom review split");
        let usable = dragged_review.main.w + dragged_r.w;
        assert!((dragged_r.w / usable - 0.35).abs() < 0.01);

        let full =
            AdeLayout::compute_with_mode(bounds, true, RightPaneMode::FullscreenEditor, None, None);
        assert!(!full.main_visible);
        assert!(full.review.is_some());
        assert!(full.diff.is_some());
    }

    #[test]
    fn bottom_cut_shrinks_all_top_cards_above_status_bar() {
        let bounds = Rect::new(0.0, 0.0, 1440.0, 900.0);
        let base = AdeLayout::compute_with_bottom_cut(
            bounds,
            true,
            RightPaneMode::Tools,
            None,
            None,
            None,
            0.0,
        );
        let cut = 346.0;
        let docked = AdeLayout::compute_with_bottom_cut(
            bounds,
            true,
            RightPaneMode::Tools,
            None,
            None,
            None,
            cut,
        );
        assert_eq!(docked.status_bar, base.status_bar);
        assert!((base.nav.h - docked.nav.h - cut).abs() < 0.01);
        assert!((base.main.h - docked.main.h - cut).abs() < 0.01);
        let base_tools = base.diff.expect("base tools");
        let docked_tools = docked.diff.expect("docked tools");
        assert!((base_tools.h - docked_tools.h - cut).abs() < 0.01);
        assert!((docked.status_bar.y - docked.main.bottom() - cut).abs() < 0.01);
    }

    #[test]
    fn proxy_status_icon_appears_right_of_settings_when_enabled() {
        let mut shell = sync_test_shell();
        let bounds = Rect::new(0.0, 0.0, 1440.0, 900.0);
        let mut renderer =
            cpui_render::Renderer::offscreen(1440.0, 900.0, 1.0, winc_theme::DARK.frame_bg)
                .unwrap();
        let press = WindowEvent::MouseInput {
            device_id: winit::event::DeviceId::dummy(),
            state: ElementState::Pressed,
            button: MouseButton::Left,
        };

        with_test_context(|ctx| {
            ctx.proxy = None;
            renderer.draw(|frame| shell.draw(ctx, frame, bounds));
            assert!(shell.last_proxy_status_rect.is_none());
            assert!(
                !shell
                    .last_hits
                    .iter()
                    .any(|h| h.target == HitTarget::ToggleProxyMenu)
            );
            assert!(shell.frame_meta((1440.0, 900.0)).proxy_status_rect.is_none());

            for status in [
                winc_app::shell::ShellProxyStatus::DefaultNetwork,
                winc_app::shell::ShellProxyStatus::Connected,
                winc_app::shell::ShellProxyStatus::Connecting,
                winc_app::shell::ShellProxyStatus::Failed,
                winc_app::shell::ShellProxyStatus::Stopped,
                winc_app::shell::ShellProxyStatus::Active,
            ] {
                ctx.proxy = Some(status);
                renderer.draw(|frame| shell.draw(ctx, frame, bounds));
                let gear = shell
                    .last_hits
                    .iter()
                    .find(|h| h.target == HitTarget::OpenSettings)
                    .expect("settings button")
                    .rect;
                let proxy = shell
                    .last_hits
                    .iter()
                    .find(|h| h.target == HitTarget::ToggleProxyMenu)
                    .expect("proxy status icon")
                    .rect;
                assert!(proxy.x > gear.right());
                assert!((proxy.y - gear.y).abs() < 0.01);
                assert_eq!(shell.last_proxy_status_rect, Some(proxy));
                assert_eq!(
                    shell.frame_meta((1440.0, 900.0)).proxy_status_rect,
                    Some(proxy)
                );
            }

            let proxy = shell.last_proxy_status_rect.expect("proxy rect");
            shell.hover = (proxy.x + proxy.w * 0.5, proxy.y + proxy.h * 0.5);
            ctx.actions.toggle_proxy_menu = None;
            assert_eq!(shell.on_window_event(ctx, &press), EventFlow::Handled);
            assert_eq!(ctx.actions.toggle_proxy_menu, Some(proxy));
        });
    }

    #[test]
    fn hit_test_prefers_last_registered_overlay_region() {
        let regions = vec![
            HitRegion {
                rect: Rect::new(0.0, 0.0, 200.0, 30.0),
                target: HitTarget::ToggleProject(PathBuf::from("/repo")),
            },
            HitRegion {
                rect: Rect::new(170.0, 5.0, 20.0, 20.0),
                target: HitTarget::RefreshWorktrees(PathBuf::from("/repo")),
            },
        ];
        assert_eq!(
            layout::hit_test(&regions, 20.0, 15.0),
            Some(HitTarget::ToggleProject(PathBuf::from("/repo")))
        );
        assert_eq!(
            layout::hit_test(&regions, 180.0, 15.0),
            Some(HitTarget::RefreshWorktrees(PathBuf::from("/repo")))
        );
        assert_eq!(layout::hit_test(&regions, 250.0, 15.0), None);
    }

    fn sample_session(
        worktree: &Path,
        bot_id: Option<&str>,
        id: &str,
        active: bool,
        selected_in_worktree: bool,
        order: u64,
    ) -> ShellAgentSession {
        ShellAgentSession {
            bot_id: bot_id.map(str::to_owned),
            dispatch_id: None,
            worktree: worktree.to_path_buf(),
            backend_key: "codex",
            id: id.to_owned(),
            title: id.to_owned(),
            active,
            selected_in_worktree,
            running: false,
            waiting: false,
            failed: false,
            error_code: None,
            retry_at: None,
            completed_at: None,
            order,
        }
    }

    #[test]
    fn navigation_remembers_each_selection_when_bots_and_worktree_share_a_path() {
        let mut shell = sync_test_shell();
        let path = PathBuf::from("/shared-worktree");
        let mut sessions = [
            sample_session(&path, None, "worktree-old", true, true, 1),
            sample_session(&path, None, "worktree-new", false, false, 2),
            sample_session(&path, Some("a"), "a-old", false, false, 3),
            sample_session(&path, Some("a"), "a-new", false, false, 4),
            sample_session(&path, Some("b"), "b-old", false, false, 5),
            sample_session(&path, Some("b"), "b-new", false, false, 6),
        ]
        .to_vec();
        let select = |id: &str| HitTarget::SelectAgentSession {
            worktree: path.clone(),
            backend_key: "codex".into(),
            session_id: id.into(),
        };
        let open_bot = |id: &str| HitTarget::OpenBot(id.into());
        let open_worktree = || HitTarget::SelectWorktree(path.clone(), path.clone());
        for (hit, expected) in [
            (select("a-old"), "a-old"),
            (open_worktree(), "worktree-old"),
            (open_bot("a"), "a-old"),
            (select("b-old"), "b-old"),
            (open_bot("a"), "a-old"),
            (open_bot("b"), "b-old"),
            (open_worktree(), "worktree-old"),
        ] {
            let action = shell_action_with_sessions(&mut shell, &sessions, |shell, ctx| {
                shell.handle_hit(hit, ctx)
            });
            let expected_bot = sessions
                .iter()
                .find(|s| s.id == expected)
                .and_then(|s| s.bot_id.as_deref());
            assert!(
                matches!(&action, Some(ShellAgentAction::OpenSession {
                    bot_id, path: opened_path, backend_key, session_id,
                }) if bot_id.as_deref() == expected_bot && opened_path == &path && backend_key == "codex" && session_id == expected),
                "expected to open {expected}, got {action:?}",
            );
            // The host exposes only one selected tab for this path.
            for session in &mut sessions {
                session.active = session.id == expected;
                session.selected_in_worktree = session.active;
            }
            shell.sync_agent_tabs(&sessions);
        }

        let close = HitTarget::CloseAgentSession {
            worktree: path.clone(),
            backend_key: "codex".into(),
            session_id: "a-old".into(),
        };
        assert!(matches!(
            shell_action_with_sessions(&mut shell, &sessions, |shell, ctx| {
                shell.handle_hit(close, ctx)
            }),
            Some(ShellAgentAction::CloseSession { session_id, .. }) if session_id == "a-old"
        ));
        sessions.retain(|s| s.id != "a-old");
        assert!(matches!(
            shell_action_with_sessions(&mut shell, &sessions, |shell, ctx| {
                shell.handle_hit(open_bot("a"), ctx)
            }),
            Some(ShellAgentAction::OpenSession { session_id, .. }) if session_id == "a-new"
        ));

        let dispatch_worktree = PathBuf::from("/dispatch-worktree");
        shell.dispatch_source_tabs.insert(
            dispatch_worktree.clone(),
            DispatchSourceTab {
                bot_id: "b".into(),
                worktree: path,
                backend_key: "codex".into(),
                session_id: "b-new".into(),
            },
        );
        assert!(matches!(
            shell_action_with_sessions(&mut shell, &sessions, |shell, ctx| {
                shell.handle_hit(HitTarget::OpenDispatchBot {
                    bot_id: "b".into(),
                    worktree: dispatch_worktree,
                }, ctx)
            }),
            Some(ShellAgentAction::OpenSession { session_id, .. }) if session_id == "b-new"
        ));
    }

    #[test]
    fn bot_navigation_selects_the_saved_tab_when_the_path_needs_restoring() {
        let mut shell = sync_test_shell();
        let path = PathBuf::from("/unvisited-worktree");
        let saved = [
            sample_session(&path, Some("a"), "a-old", false, true, 1),
            sample_session(&path, Some("a"), "a-new", false, false, 2),
            sample_session(&path, Some("b"), "b-new", false, false, 3),
            sample_session(&path, None, "ordinary", false, false, 4),
        ];
        shell.saved_agent_tabs =
            compute_next_saved_tabs(&saved, &[], &mut BTreeSet::new(), &mut BTreeSet::new());

        let action = hit_action(&mut shell, HitTarget::OpenBot("a".into()));
        let Some(ShellAgentAction::RestoreTabs {
            bot_id: opened_bot,
            path: opened_path,
            tabs,
        }) = action
        else {
            panic!("expected to restore tabs, got {action:?}");
        };
        assert_eq!(opened_bot.as_deref(), Some("a"));
        assert_eq!(opened_path, path);
        assert_eq!(tabs.len(), 2);
        assert!(tabs.iter().all(|tab| tab.bot_id.as_deref() == Some("a")));
        let active: Vec<_> = tabs.iter().filter(|tab| tab.active).collect();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].bot_id.as_deref(), Some("a"));
        assert_eq!(active[0].backend_key, "codex");
        assert_eq!(active[0].session_id, "a-old");

        // Opening the ordinary workspace at the same path restores only ordinary tabs.
        let ws_action = shell.open_or_restore_worktree(path.clone());
        let ShellAgentAction::RestoreTabs {
            bot_id: ws_bot,
            path: ws_path,
            tabs: ws_tabs,
        } = ws_action
        else {
            panic!("expected ordinary workspace restore, got {ws_action:?}");
        };
        assert!(ws_bot.is_none());
        assert_eq!(ws_path, path);
        assert_eq!(ws_tabs.len(), 1);
        assert_eq!(ws_tabs[0].session_id, "ordinary");
    }

    #[test]
    fn bound_bot_and_workspace_scopes_do_not_cross_activate_or_drop_tabs() {
        let mut shell = sync_test_shell();
        let repo = PathBuf::from("/shared-repo");
        shell.bot_records.push(BotRecord {
            id: "bot-repo".into(),
            name: "RepoBot".into(),
            avatar: None,
            color: None,
            backend: Backend::Codex,
            workspace_dir: Some(repo.clone()),
            system_prompt: "repo persona".into(),
            memory_enabled: false,
            sessions: Vec::new(),
            created_at: 1,
        });
        shell.bots = shell.bot_records.iter().map(bot_entry_from_record).collect();

        // Seed a saved Bot tab (not yet seen live) alongside a live ordinary session.
        shell.saved_agent_tabs.push(SavedAgentTab {
            bot_id: Some("bot-repo".into()),
            worktree: repo.clone(),
            backend: Backend::Codex,
            session_id: "bot-1".into(),
            title: "bot-1".into(),
            active: true,
            order: 1,
        });
        let bot_tab = sample_session(&repo, Some("bot-repo"), "bot-1", true, true, 1);

        // Switching to the ordinary workspace at the same path must NOT restore the Bot tab.
        let action = shell_action_with_sessions(&mut shell, &[], |shell, ctx| {
            shell.handle_hit(HitTarget::SelectWorktree(repo.clone(), repo.clone()), ctx);
        });
        assert!(
            matches!(action, Some(ShellAgentAction::OpenWorktree { path, .. }) if path == repo)
        );
        assert!(shell.active_bot_id.is_none());

        // Switching from a live Bot session to a live ordinary session clears active_bot_id.
        shell.follow_bot_session(&[bot_tab]);
        assert_eq!(shell.active_bot_id.as_deref(), Some("bot-repo"));
        let plain_tab = sample_session(&repo, None, "plain-1", true, true, 2);
        shell.follow_bot_session(&[plain_tab.clone()]);
        assert!(shell.active_bot_id.is_none());

        // Persisting the ordinary scope keeps the unseen Bot's saved tab intact.
        shell.sync_agent_tabs(&[plain_tab]);
        assert_eq!(shell.saved_agent_tabs.len(), 2);
        assert!(
            shell
                .saved_agent_tabs
                .iter()
                .any(|t| t.session_id == "bot-1" && t.bot_id.as_deref() == Some("bot-repo"))
        );
        assert!(
            shell
                .saved_agent_tabs
                .iter()
                .any(|t| t.session_id == "plain-1" && t.bot_id.is_none())
        );

        // `+` inside the Bot panel preserves bot_id, honors the requested backend, and injects context.
        let new_action = shell_action(&mut shell, |shell, ctx| {
            shell.on_new_bot_session(ctx, "bot-repo".into(), "claude".into());
        });
        assert!(matches!(
            new_action,
            Some(ShellAgentAction::NewSession {
                bot_id: Some(id),
                path,
                backend_key,
                system_prompt: Some(prompt),
                ..
            }) if id == "bot-repo" && path == repo && backend_key == "claude" && prompt.contains("repo persona")
        ));
    }

    #[test]
    fn sync_agent_tabs_persists_selected_in_worktree_when_parked() {
        let wt_active = PathBuf::from("/wt-active");
        let wt_parked = PathBuf::from("/wt-parked");
        let live = vec![
            sample_session(&wt_active, None, "a-1", true, true, 1),
            sample_session(&wt_active, None, "a-2", false, false, 2),
            sample_session(&wt_parked, None, "p-1", false, true, 10),
            sample_session(&wt_parked, None, "p-2", false, false, 20),
        ];
        let mut seen = BTreeSet::new();
        let mut restored = BTreeSet::new();

        let next = compute_next_saved_tabs(&live, &[], &mut seen, &mut restored);

        let saved = |id: &str| next.iter().find(|t| t.session_id == id).unwrap();
        assert!(saved("a-1").active);
        assert!(!saved("a-2").active);
        assert!(saved("p-1").active);
        assert!(!saved("p-2").active);
    }

    #[test]
    fn build_display_sessions_preserves_saved_active_as_selected_in_worktree() {
        let wt_saved = PathBuf::from("/wt-saved");
        let saved_agent_tabs = vec![
            SavedAgentTab {
                bot_id: Some("bot-1".into()),
                worktree: wt_saved.clone(),
                backend: Backend::Codex,
                session_id: "s-1".into(),
                title: "s-1".into(),
                active: true,
                order: 10,
            },
            SavedAgentTab {
                bot_id: Some("bot-1".into()),
                worktree: wt_saved.clone(),
                backend: Backend::Codex,
                session_id: "s-2".into(),
                title: "s-2".into(),
                active: false,
                order: 20,
            },
        ];

        let display = merge_display_sessions(&[], &saved_agent_tabs, &BTreeSet::new());
        let find = |id: &str| display.iter().find(|s| s.id == id).unwrap();
        assert!(!find("s-1").active);
        assert!(find("s-1").selected_in_worktree);
        assert!(!find("s-2").active);
        assert!(!find("s-2").selected_in_worktree);
    }

    #[test]
    fn pick_preferred_session_prefers_selected_in_worktree_over_order() {
        let bot_wt = PathBuf::from("/bot-wt");
        let repo_wt = PathBuf::from("/repo-wt");
        let live = [
            // Older tab is selected_in_worktree; newer tab is not. Neither is foreground active.
            sample_session(&bot_wt, Some("bot-1"), "bot-old-selected", false, true, 10),
            sample_session(&bot_wt, Some("bot-1"), "bot-new", false, false, 20),
            // Mixed worktree with a bot session.
            sample_session(&repo_wt, Some("bot-x"), "wt-bot", false, false, 30),
            sample_session(&repo_wt, None, "wt-old-selected", false, true, 15),
            sample_session(&repo_wt, None, "wt-new", false, false, 25),
        ];

        let bot_target =
            pick_preferred_session(live.iter().filter(|s| s.bot_id.as_deref() == Some("bot-1")))
                .unwrap();
        assert_eq!(bot_target.id, "bot-old-selected");

        let wt_target = pick_preferred_session(
            live.iter()
                .filter(|s| s.worktree == repo_wt && s.bot_id.is_none()),
        )
        .unwrap();
        assert_eq!(wt_target.id, "wt-old-selected");

        // Foreground active still wins over parked selected_in_worktree.
        let with_fg = [
            sample_session(&bot_wt, Some("bot-1"), "parked-sel", false, true, 100),
            sample_session(&bot_wt, Some("bot-1"), "fg-active", true, true, 1),
        ];
        assert_eq!(
            pick_preferred_session(with_fg.iter()).unwrap().id,
            "fg-active"
        );
    }

    #[test]
    fn refreshed_worktrees_show_newly_added_and_persist() {
        let repo = PathBuf::from("/repo");
        let hidden_old = PathBuf::from("/repo-old-hidden");
        let new_wt = PathBuf::from("/repo-new");
        let mut visible = BTreeMap::from([(repo.clone(), vec![repo.clone()])]);
        let prev = vec![test_wt("/repo", "main"), test_wt("/repo-old-hidden", "old")];
        let curr = vec![
            test_wt("/repo", "main"),
            test_wt("/repo-old-hidden", "old"),
            test_wt("/repo-new", "feat/new"),
        ];

        let (changed, removed, added) =
            reconcile_refreshed_worktrees(&mut visible, &repo, Some(&prev), &curr, &[]);
        assert!(changed);
        assert!(removed.is_empty());
        assert_eq!(added, BTreeSet::from([new_wt.clone()]));
        assert_eq!(visible[&repo], vec![repo.clone(), new_wt]);
        assert!(!visible[&repo].contains(&hidden_old));
    }

    #[test]
    fn first_worktree_load_preserves_hidden_worktrees() {
        let repo = PathBuf::from("/repo");
        let mut visible = BTreeMap::from([(repo.clone(), vec![repo.clone()])]);
        let curr = vec![test_wt("/repo", "main"), test_wt("/repo-old-hidden", "old")];

        let (changed, removed, added) =
            reconcile_refreshed_worktrees(&mut visible, &repo, None, &curr, &[]);
        assert!(!changed);
        assert!(removed.is_empty());
        assert!(added.is_empty());
        assert_eq!(visible[&repo], vec![repo]);
    }

    #[test]
    fn refreshed_worktrees_remove_deleted_entries() {
        let repo = PathBuf::from("/repo");
        let gone = PathBuf::from("/repo-gone");
        let keep = PathBuf::from("/repo-keep");
        let mut visible =
            BTreeMap::from([(repo.clone(), vec![repo.clone(), keep.clone(), gone.clone()])]);
        let prev = vec![
            test_wt("/repo", "main"),
            test_wt("/repo-keep", "keep"),
            test_wt("/repo-gone", "gone"),
        ];
        let curr = vec![test_wt("/repo", "main"), test_wt("/repo-keep", "keep")];

        let (changed, removed, added) =
            reconcile_refreshed_worktrees(&mut visible, &repo, Some(&prev), &curr, &[]);
        assert!(changed);
        assert_eq!(removed, BTreeSet::from([gone]));
        assert!(added.is_empty());
        assert_eq!(visible[&repo], vec![repo, keep]);
    }

    #[test]
    fn refreshed_worktrees_treat_equivalent_windows_paths_as_same() {
        let repo = PathBuf::from(r"C:\work\repo");
        let wt_old = PathBuf::from(r"C:\work\repo-wt");
        let wt_rewritten = PathBuf::from("c:/Work/REPO-WT/");
        let wt_new = PathBuf::from(r"C:\work\repo-new");
        let mut visible = BTreeMap::from([(repo.clone(), vec![repo.clone(), wt_old.clone()])]);
        let mut expanded = BTreeSet::from([wt_old.clone()]);
        let mut auto_expanded = BTreeSet::from([wt_old.clone()]);
        let mut prefs = nav_tree_prefs::NavTreePrefs::default();
        prefs.set_worktree_expanded(&wt_old, true);
        prefs.set_worktree_expanded(&wt_new, true);

        let prev = vec![
            test_wt(r"C:\work\repo", "main"),
            test_wt(r"C:\work\repo-wt", "feat/case"),
        ];
        // 仅等价路径换写（大小写、斜杠、尾部斜杠）时不得视为移除或新增，也不得丢展开态。
        let curr_only_rewrite = vec![
            test_wt("c:/WORK/repo/", "main"),
            test_wt("c:/Work/REPO-WT/", "feat/case"),
        ];
        let (changed, removed, added) = reconcile_refreshed_worktrees(
            &mut visible,
            &repo,
            Some(&prev),
            &curr_only_rewrite,
            &[],
        );
        assert!(!changed);
        assert!(removed.is_empty());
        assert!(added.is_empty());
        assert_eq!(visible[&repo], vec![repo.clone(), wt_old.clone()]);
        apply_refreshed_worktree_expansion(
            &mut expanded,
            &mut auto_expanded,
            &prefs,
            &removed,
            &added,
        );
        assert!(expanded.iter().any(|p| draw::same_path(p, &wt_rewritten)));
        assert!(
            auto_expanded
                .iter()
                .any(|p| draw::same_path(p, &wt_rewritten))
        );

        // 同一轮刷新中既有等价路径换写，又有真正新增工作树：不重复追加旧项，正常恢复新项偏好。
        let curr_with_new = vec![
            test_wt("c:/WORK/repo/", "main"),
            test_wt("c:/Work/REPO-WT/", "feat/case"),
            test_wt(r"C:\work\repo-new", "feat/new"),
        ];
        let (changed, removed, added) =
            reconcile_refreshed_worktrees(&mut visible, &repo, Some(&prev), &curr_with_new, &[]);
        assert!(changed);
        assert!(removed.is_empty());
        assert_eq!(added, BTreeSet::from([wt_new.clone()]));
        assert_eq!(
            visible[&repo],
            vec![repo, wt_old.clone(), wt_new.clone()]
        );
        apply_refreshed_worktree_expansion(
            &mut expanded,
            &mut auto_expanded,
            &prefs,
            &removed,
            &added,
        );
        assert!(expanded.iter().any(|p| draw::same_path(p, &wt_rewritten)));
        assert!(expanded.iter().any(|p| draw::same_path(p, &wt_new)));
        assert!(
            auto_expanded
                .iter()
                .any(|p| draw::same_path(p, &wt_rewritten))
        );
    }

    #[test]
    fn refreshed_worktrees_handle_empty_main_only_list_on_remove_and_reappear() {
        let repo = PathBuf::from("/repo");
        let wt_saved = PathBuf::from("/repo-wt-saved");
        let mut visible = BTreeMap::from([(repo.clone(), vec![repo.clone(), wt_saved.clone()])]);
        let mut expanded = BTreeSet::from([repo.clone(), wt_saved.clone()]);
        let mut auto_expanded = BTreeSet::from([wt_saved.clone()]);
        let mut prefs = nav_tree_prefs::NavTreePrefs::default();
        prefs.set_worktree_expanded(&wt_saved, true);

        let full = vec![test_wt("/repo", "main"), test_wt("/repo-wt-saved", "feat")];
        // 移除最后一个附属工作树后，git.worktrees() 在主树单独时返回空列表 []。
        let (changed, removed, added) =
            reconcile_refreshed_worktrees(&mut visible, &repo, Some(&full), &[], &[]);
        assert!(changed);
        assert_eq!(removed, BTreeSet::from([wt_saved.clone()]));
        assert!(added.is_empty());
        assert_eq!(visible[&repo], vec![repo.clone()]);
        apply_refreshed_worktree_expansion(
            &mut expanded,
            &mut auto_expanded,
            &prefs,
            &removed,
            &added,
        );
        assert!(expanded.iter().any(|p| draw::same_path(p, &repo)));
        assert!(!expanded.iter().any(|p| draw::same_path(p, &wt_saved)));
        assert!(auto_expanded.is_empty());

        // 若用户隐藏了主树，随后从空列表 [] 再次发现附属工作树时，不应将主树误判为新增或强制回显。
        visible.insert(repo.clone(), Vec::new());
        let (changed, removed, added) =
            reconcile_refreshed_worktrees(&mut visible, &repo, Some(&[]), &full, &[]);
        assert!(changed);
        assert!(removed.is_empty());
        assert_eq!(added, BTreeSet::from([wt_saved.clone()]));
        assert_eq!(visible[&repo], vec![wt_saved.clone()]);
        apply_refreshed_worktree_expansion(
            &mut expanded,
            &mut auto_expanded,
            &prefs,
            &removed,
            &added,
        );
        assert!(expanded.iter().any(|p| draw::same_path(p, &wt_saved)));
    }

    #[test]
    fn apply_refreshed_worktree_expansion_cleans_removed_before_restoring_added() {
        let wt_saved_open = PathBuf::from(r"C:\work\wt-open");
        let wt_saved_open_alt = PathBuf::from("c:/Work/WT-OPEN/");
        let wt_saved_closed = PathBuf::from(r"C:\work\wt-closed");
        let wt_saved_closed_alt = PathBuf::from("c:/Work/WT-CLOSED/");

        let mut prefs = nav_tree_prefs::NavTreePrefs::default();
        prefs.set_worktree_expanded(&wt_saved_open, true);
        prefs.set_worktree_expanded(&wt_saved_closed, false);

        let mut expanded = BTreeSet::from([wt_saved_open.clone(), wt_saved_closed.clone()]);
        let mut auto_expanded = BTreeSet::from([wt_saved_open.clone()]);
        let removed = BTreeSet::from([wt_saved_open.clone(), wt_saved_closed]);
        let added = BTreeSet::from([wt_saved_open_alt.clone(), wt_saved_closed_alt.clone()]);

        apply_refreshed_worktree_expansion(
            &mut expanded,
            &mut auto_expanded,
            &prefs,
            &removed,
            &added,
        );
        assert!(
            expanded
                .iter()
                .any(|p| draw::same_path(p, &wt_saved_open_alt))
        );
        assert!(
            !expanded
                .iter()
                .any(|p| draw::same_path(p, &wt_saved_closed_alt))
        );
        assert!(
            !auto_expanded
                .iter()
                .any(|p| draw::same_path(p, &wt_saved_open))
        );
    }

    #[test]
    fn snapshot_sync_appends_runtime_added_worktrees_without_unhiding_old() {
        let repo = PathBuf::from("/repo");
        let hidden_locally = PathBuf::from("/repo-hidden");
        let dispatched = PathBuf::from("/repo-dispatched");
        let other_repo = PathBuf::from("/other");
        let mut local = BTreeMap::from([(repo.clone(), vec![repo.clone()])]);
        let previous = BTreeMap::from([(repo.clone(), vec![repo.clone(), hidden_locally.clone()])]);
        let current = BTreeMap::from([
            (
                repo.clone(),
                vec![repo.clone(), hidden_locally.clone(), dispatched.clone()],
            ),
            (other_repo.clone(), vec![other_repo.clone()]),
        ]);

        sync_visible_worktrees_from_snapshot(&mut local, &previous, &current);
        assert_eq!(local[&repo], vec![repo, dispatched]);
        assert!(!local[&PathBuf::from("/repo")].contains(&hidden_locally));
        assert_eq!(local[&other_repo], vec![other_repo]);
    }

    #[test]
    fn poll_host_dispatches_reports_error_code_without_fallback() {
        let dir = std::env::temp_dir().join(format!(
            "winc-ade-poll-no-fb-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let wt = dir.join("wt");
        std::fs::create_dir_all(&wt).unwrap();

        let mut runtime = RuntimeClient::start_in_process(
            RuntimeConfig {
                state_path: None,
                host_managed_dispatch: true,
            },
            || {},
        );
        // quota_exceeded must report error_code/retry_at and must NOT auto-dispatch a fallback backend.
        runtime
            .send(RuntimeCommand::DispatchTask(
                winc_ade_runtime::DispatchRequest {
                    repo: dir.clone(),
                    branch: "feat/no-fb".to_owned(),
                    base_ref: None,
                    backend: None,
                    brief: "fix bug".to_owned(),
                    from_bot: Some("bot-2".to_owned()),
                    worktree_path: Some(wt.clone()),
                    model: None,
                    effort: None,
                    permissions: None,
                    fallback_backends: Vec::new(),
                },
            ))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && runtime.snapshot().dispatches.is_empty() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let d1 = runtime.snapshot().dispatches[0].clone();

        let mut active_host_dispatches = BTreeMap::new();
        active_host_dispatches.insert(
            d1.id.clone(),
            DispatchTrack {
                last_running: true,
                last_failed: false,
                reported_terminal: false,
                branch: d1.branch.clone(),
                from_bot: d1.from_bot.clone(),
            },
        );
        let failed_quota_session = ShellAgentSession {
            bot_id: None,
            dispatch_id: Some(d1.id.clone()),
            worktree: wt.clone(),
            backend_key: "codex",
            id: "thread-1".to_owned(),
            title: "d1".to_owned(),
            active: false,
            selected_in_worktree: false,
            running: false,
            waiting: false,
            failed: true,
            error_code: Some("quota_exceeded".to_owned()),
            retry_at: Some("4:09 AM".to_owned()),
            completed_at: None,
            order: 1,
        };
        poll_host_dispatches_on(
            &mut runtime,
            &mut active_host_dispatches,
            &[failed_quota_session],
        );

        runtime.send(RuntimeCommand::Ping).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if runtime.drain_events().contains(&RuntimeEvent::Pong) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let snap = runtime.snapshot();
        assert_eq!(snap.dispatches.len(), 1, "must not auto-dispatch fallback");
        let updated_d1 = snap.dispatches.iter().find(|d| d.id == d1.id).unwrap();
        assert_eq!(updated_d1.error_code.as_deref(), Some("quota_exceeded"));
        assert_eq!(updated_d1.retry_at.as_deref(), Some("4:09 AM"));
        let sum = updated_d1.summary.as_deref().unwrap_or("");
        assert!(sum.contains("quota_exceeded"), "summary: {sum}");
        assert!(sum.contains("4:09 AM"), "summary: {sum}");
        assert!(!sum.contains("切换至"), "summary must not switch: {sum}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_expand_running_worktree_once_and_respects_manual_collapse() {
        let mut expanded = BTreeSet::new();
        let mut auto_expanded = BTreeSet::new();
        let wt = PathBuf::from("G:/code/Winc.worktrees/ade-task");
        let running_session = ShellAgentSession {
            bot_id: None,
            dispatch_id: Some("d-1".to_owned()),
            worktree: wt.clone(),
            backend_key: "codex",
            id: "t-1".to_owned(),
            title: "task".to_owned(),
            active: false,
            selected_in_worktree: false,
            running: true,
            waiting: false,
            failed: false,
            error_code: None,
            retry_at: None,
            completed_at: None,
            order: 1,
        };

        // 首次出现 running 会话时自动展开。
        sync_auto_expanded_worktrees(
            &mut expanded,
            &mut auto_expanded,
            std::slice::from_ref(&running_session),
        );
        assert!(expanded.contains(&wt));
        assert!(auto_expanded.contains(&wt));

        // 用户手动收起后，只要该轮任务仍在运行，就不会被强行弹回。
        expanded.remove(&wt);
        sync_auto_expanded_worktrees(
            &mut expanded,
            &mut auto_expanded,
            std::slice::from_ref(&running_session),
        );
        assert!(!expanded.contains(&wt));
        assert!(auto_expanded.contains(&wt));

        // 任务全部完成后清理 auto_expanded 记录，下一轮新任务可再次自动展开。
        let mut idle_session = running_session.clone();
        idle_session.running = false;
        sync_auto_expanded_worktrees(&mut expanded, &mut auto_expanded, &[idle_session]);
        assert!(!auto_expanded.contains(&wt));
        assert!(!expanded.contains(&wt));

        sync_auto_expanded_worktrees(&mut expanded, &mut auto_expanded, &[running_session]);
        assert!(expanded.contains(&wt));
    }

    fn make_test_bot(id: &str, name: &str) -> BotRecord {
        BotRecord {
            id: id.to_owned(),
            name: name.to_owned(),
            avatar: None,
            color: None,
            backend: Backend::Codex,
            workspace_dir: None,
            system_prompt: String::new(),
            memory_enabled: true,
            sessions: Vec::new(),
            created_at: 0,
        }
    }

    fn make_test_project(
        root: &Path,
        name: &str,
        last_opened_at: u32,
    ) -> winc_ade_runtime::ProjectRecord {
        let json = winc_config::Json::object([(
            "projects",
            winc_config::Json::Array(vec![winc_config::Json::object([
                (
                    "root",
                    winc_config::Json::String(root.to_string_lossy().into_owned()),
                ),
                ("name", winc_config::Json::String(name.to_owned())),
                (
                    "lastOpenedAt",
                    winc_config::Json::Number(f64::from(last_opened_at)),
                ),
            ])]),
        )]);
        winc_ade_runtime::store::decode_state(&json)
            .expect("decode test project")
            .projects
            .pop()
            .expect("decoded project record")
    }

    #[test]
    fn u1_mixed_tree_toggles_survive_refresh_and_restart() {
        let base = std::env::temp_dir().join(format!(
            "ade-u1-tree-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let bots_root = base.join("bots");
        let prefs_path = base.join("ade-nav-tree.json");
        std::fs::create_dir_all(&bots_root).unwrap();

        let repo_a = base.join("repo-a");
        let repo_b = base.join("repo-b");
        let wt_a1 = base.join("repo-a-wt-1");
        let wt_a2 = base.join("repo-a-wt-2");
        let wt_b1 = base.join("repo-b-wt-1");

        let make_snapshot = |bots: Vec<BotRecord>| {
            let mut snapshot = RuntimeSnapshot::default();
            snapshot.ui.bots_root = Some(bots_root.clone());
            snapshot.ui.bots_repo_url = Some("https://example.com/bots.git".into());
            snapshot.ui.bots_auto_sync = false;
            snapshot.projects = vec![
                make_test_project(&repo_a, "repo-a", 1),
                make_test_project(&repo_b, "repo-b", 2),
            ];
            snapshot.worktrees.insert(
                repo_a.clone(),
                vec![
                    WorktreeRecord {
                        path: repo_a.clone(),
                        branch: Some("main".into()),
                        oid: None,
                        locked: false,
                        prunable: false,
                    },
                    WorktreeRecord {
                        path: wt_a1.clone(),
                        branch: Some("feat-a1".into()),
                        oid: None,
                        locked: false,
                        prunable: false,
                    },
                    WorktreeRecord {
                        path: wt_a2.clone(),
                        branch: Some("feat-a2".into()),
                        oid: None,
                        locked: false,
                        prunable: false,
                    },
                ],
            );
            snapshot.worktrees.insert(
                repo_b.clone(),
                vec![
                    WorktreeRecord {
                        path: repo_b.clone(),
                        branch: Some("main".into()),
                        oid: None,
                        locked: false,
                        prunable: false,
                    },
                    WorktreeRecord {
                        path: wt_b1.clone(),
                        branch: Some("feat-b1".into()),
                        oid: None,
                        locked: false,
                        prunable: false,
                    },
                ],
            );
            snapshot.bots = bots;
            snapshot
        };

        let initial_bots = vec![
            make_test_bot("bot-1", "Bot 1"),
            make_test_bot("bot-2", "Bot 2"),
            make_test_bot("bot-3", "Bot 3"),
        ];
        let mut shell = WincAdeShell::with_runtime_snapshot_with_prefs(
            AppWake::Noop,
            RuntimeClient::new(),
            make_snapshot(initial_bots.clone()),
            Some(prefs_path.clone()),
        );

        // 混合切换项目总组/单项、Bot总组/单项、worktree。
        hit_action(&mut shell, HitTarget::ToggleProjectsSection);
        hit_action(&mut shell, HitTarget::ToggleProject(repo_a.clone()));
        hit_action(&mut shell, HitTarget::ToggleBotsSection);
        hit_action(&mut shell, HitTarget::ToggleBot("bot-1".into()));
        hit_action(&mut shell, HitTarget::ToggleBot("bot-2".into()));
        hit_action(&mut shell, HitTarget::ToggleBot("bot-2".into()));
        hit_action(&mut shell, HitTarget::ToggleBot("bot-3".into()));
        hit_action(&mut shell, HitTarget::ToggleWorktreeSessions(wt_a1.clone()));
        hit_action(&mut shell, HitTarget::ToggleWorktreeSessions(wt_a2.clone()));
        hit_action(&mut shell, HitTarget::ToggleWorktreeSessions(wt_a2.clone()));
        hit_action(&mut shell, HitTarget::ToggleWorktreeSessions(wt_b1.clone()));

        assert!(shell.projects_collapsed);
        assert!(shell.bots_collapsed);
        assert!(shell.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_a)));
        assert!(!shell.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_b)));
        assert!(!shell.bots.iter().find(|b| b.id == "bot-1").unwrap().collapsed);
        assert!(shell.bots.iter().find(|b| b.id == "bot-2").unwrap().collapsed);
        assert!(!shell.bots.iter().find(|b| b.id == "bot-3").unwrap().collapsed);
        assert!(shell.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_a1)));
        assert!(!shell.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_a2)));
        assert!(shell.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_b1)));

        // 刷新路径 1：sync_bots_from_root 发现新 Bot，旧 Bot 折叠状态保持不变，新 Bot 沿用默认折叠。
        std::fs::create_dir_all(bots_root.join("bot-4")).unwrap();
        std::fs::write(
            bots_root.join("bot-4/bot.json"),
            r#"{"id":"bot-4","name":"Bot 4","agent":"codex"}"#,
        )
        .unwrap();
        shell.sync_bots_from_root(false);
        assert!(!shell.bots.iter().find(|b| b.id == "bot-1").unwrap().collapsed);
        assert!(shell.bots.iter().find(|b| b.id == "bot-2").unwrap().collapsed);
        assert!(!shell.bots.iter().find(|b| b.id == "bot-3").unwrap().collapsed);
        assert!(shell.bots.iter().find(|b| b.id == "bot-4").unwrap().collapsed);

        // 刷新路径 2：运行时快照刷新（poll_runtime_events）新增 bot-5，既有手动状态逐项不变。
        let mut runtime = RuntimeClient::start_in_process(
            RuntimeConfig {
                state_path: None,
                host_managed_dispatch: true,
            },
            || {},
        );
        let mut refreshed_bots = shell.bot_records.clone();
        refreshed_bots.push(make_test_bot("bot-5", "Bot 5"));
        runtime
            .send(RuntimeCommand::SaveBots(refreshed_bots.clone()))
            .unwrap();
        runtime.send(RuntimeCommand::Ping).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while runtime.snapshot().bots.len() < 5 {
            assert!(Instant::now() < deadline, "timed out waiting for SaveBots");
            std::thread::sleep(Duration::from_millis(10));
        }
        shell.runtime = runtime;
        shell_action(&mut shell, |shell, ctx| {
            let _ = shell.pump_runtime(ctx);
        });
        assert!(shell.projects_collapsed);
        assert!(shell.bots_collapsed);
        assert!(shell.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_a)));
        assert!(!shell.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_b)));
        assert!(!shell.bots.iter().find(|b| b.id == "bot-1").unwrap().collapsed);
        assert!(shell.bots.iter().find(|b| b.id == "bot-2").unwrap().collapsed);
        assert!(!shell.bots.iter().find(|b| b.id == "bot-3").unwrap().collapsed);
        assert!(shell.bots.iter().find(|b| b.id == "bot-4").unwrap().collapsed);
        assert!(shell.bots.iter().find(|b| b.id == "bot-5").unwrap().collapsed);
        assert!(shell.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_a1)));
        assert!(!shell.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_a2)));
        assert!(shell.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_b1)));
        shell.runtime.shutdown();

        // 重启：仅带 bot-1/bot-2 启动，随后经刷新同步到 bot-3，验证重启及延迟刷新后逐项一致。
        let restart_runtime = RuntimeClient::start_in_process(
            RuntimeConfig {
                state_path: None,
                host_managed_dispatch: true,
            },
            || {},
        );
        let mut restarted = WincAdeShell::with_runtime_snapshot_with_prefs(
            AppWake::Noop,
            restart_runtime,
            make_snapshot(vec![
                make_test_bot("bot-1", "Bot 1"),
                make_test_bot("bot-2", "Bot 2"),
            ]),
            Some(prefs_path),
        );
        assert!(restarted.projects_collapsed);
        assert!(restarted.bots_collapsed);
        assert!(restarted.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_a)));
        assert!(!restarted.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_b)));
        assert!(!restarted.bots.iter().find(|b| b.id == "bot-1").unwrap().collapsed);
        assert!(restarted.bots.iter().find(|b| b.id == "bot-2").unwrap().collapsed);
        assert!(restarted.bots.iter().find(|b| b.id == "bot-4").unwrap().collapsed);
        assert!(restarted.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_a1)));
        assert!(!restarted.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_a2)));
        assert!(restarted.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_b1)));

        // bot-3 在重启后通过运行时刷新到达，仍按 Bot ID 恢复已保存的展开偏好。
        restarted
            .runtime
            .send(RuntimeCommand::SaveBots(initial_bots))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while restarted.runtime.snapshot().bots.len() < 3 {
            assert!(Instant::now() < deadline, "timed out waiting for restarted SaveBots");
            std::thread::sleep(Duration::from_millis(10));
        }
        shell_action(&mut restarted, |shell, ctx| {
            let _ = shell.pump_runtime(ctx);
        });
        assert!(!restarted.bots.iter().find(|b| b.id == "bot-3").unwrap().collapsed);
        restarted.runtime.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn u2_missing_legacy_and_new_items_keep_defaults() {
        let base = std::env::temp_dir().join(format!(
            "ade-u2-tree-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let bots_root = base.join("bots");
        let prefs_path = base.join("ade-nav-tree.json");
        std::fs::create_dir_all(&bots_root).unwrap();

        let repo_old = base.join("repo-old");
        let repo_new = base.join("repo-new");
        let wt_old = base.join("wt-old");
        let wt_new = base.join("wt-new");

        let mut snapshot = RuntimeSnapshot::default();
        snapshot.ui.bots_root = Some(bots_root.clone());
        snapshot.ui.bots_repo_url = Some("https://example.com/bots.git".into());
        snapshot.ui.bots_auto_sync = false;
        snapshot.projects = vec![make_test_project(&repo_old, "repo-old", 1)];
        snapshot.bots = vec![make_test_bot("bot-old", "Old Bot")];

        // 1) 无记录文件时，全部沿用默认状态。
        let mut shell = WincAdeShell::with_runtime_snapshot_with_prefs(
            AppWake::Noop,
            RuntimeClient::new(),
            snapshot.clone(),
            Some(prefs_path.clone()),
        );
        assert!(!shell.bots_collapsed);
        assert!(!shell.projects_collapsed);
        assert!(shell.collapsed_projects.is_empty());
        assert!(shell.expanded_worktrees.is_empty());
        assert!(shell.bots[0].collapsed);

        // 手动修改已有项后落盘。
        hit_action(&mut shell, HitTarget::ToggleProject(repo_old.clone()));
        hit_action(&mut shell, HitTarget::ToggleBot("bot-old".into()));
        hit_action(&mut shell, HitTarget::ToggleWorktreeSessions(wt_old.clone()));

        // 2) 重启并加入新增项目、新增 Bot、新增 worktree：旧项保留偏好，新增项沿用默认。
        snapshot
            .projects
            .push(make_test_project(&repo_new, "repo-new", 2));
        snapshot.bots.push(make_test_bot("bot-new", "New Bot"));
        let restarted = WincAdeShell::with_runtime_snapshot_with_prefs(
            AppWake::Noop,
            RuntimeClient::new(),
            snapshot.clone(),
            Some(prefs_path.clone()),
        );
        assert!(!restarted.bots_collapsed);
        assert!(!restarted.projects_collapsed);
        assert!(restarted.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_old)));
        assert!(!restarted.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_new)));
        assert!(!restarted.bots.iter().find(|b| b.id == "bot-old").unwrap().collapsed);
        assert!(restarted.bots.iter().find(|b| b.id == "bot-new").unwrap().collapsed);
        assert!(restarted.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_old)));
        assert!(!restarted.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_new)));

        // 3) 旧版不完整配置文件：缺失字段沿用默认，不报错。
        std::fs::write(&prefs_path, r#"{"version":1}"#).unwrap();
        let legacy = WincAdeShell::with_runtime_snapshot_with_prefs(
            AppWake::Noop,
            RuntimeClient::new(),
            snapshot,
            Some(prefs_path),
        );
        assert!(!legacy.bots_collapsed);
        assert!(!legacy.projects_collapsed);
        assert!(legacy.collapsed_projects.is_empty());
        assert!(legacy.expanded_worktrees.is_empty());
        assert!(legacy.bots.iter().all(|b| b.collapsed));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn u1_u2_temporary_expands_do_not_overwrite_manual_preferences() {
        let base = std::env::temp_dir().join(format!(
            "ade-u1-temp-expand-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let bots_root = base.join("bots");
        let prefs_path = base.join("ade-nav-tree.json");
        std::fs::create_dir_all(&bots_root).unwrap();

        let repo_collapsed = base.join("repo-collapsed");
        let repo_other = base.join("repo-other");
        let wt_default = base.join("wt-default");
        let wt_manual_collapsed = base.join("wt-manual-collapsed");
        let wt_manual_expanded = base.join("wt-manual-expanded");

        let mut snapshot = RuntimeSnapshot::default();
        snapshot.ui.bots_root = Some(bots_root);
        snapshot.ui.bots_repo_url = Some("https://example.com/bots.git".into());
        snapshot.ui.bots_auto_sync = false;
        snapshot.bots = vec![make_test_bot("bot-1", "Bot 1")];

        let mut shell = WincAdeShell::with_runtime_snapshot_with_prefs(
            AppWake::Noop,
            RuntimeClient::new(),
            snapshot.clone(),
            Some(prefs_path.clone()),
        );

        // 建立手动偏好：折叠 Bots 总组、折叠 repo_collapsed、显式折叠 wt_manual_collapsed、显式展开 wt_manual_expanded。
        hit_action(&mut shell, HitTarget::ToggleBotsSection);
        hit_action(&mut shell, HitTarget::ToggleProject(repo_collapsed.clone()));
        hit_action(
            &mut shell,
            HitTarget::ToggleWorktreeSessions(wt_manual_collapsed.clone()),
        );
        hit_action(
            &mut shell,
            HitTarget::ToggleWorktreeSessions(wt_manual_collapsed.clone()),
        );
        hit_action(
            &mut shell,
            HitTarget::ToggleWorktreeSessions(wt_manual_expanded.clone()),
        );

        // 触发各类临时展开：运行中会话自动展开、+WT 临时展开项目、新建 Bot 会话临时展开 Bots/Bot。
        let running_default = ShellAgentSession {
            bot_id: None,
            dispatch_id: Some("d-1".to_owned()),
            worktree: wt_default.clone(),
            backend_key: "codex",
            id: "s-1".to_owned(),
            title: "run-1".to_owned(),
            active: false,
            selected_in_worktree: false,
            running: true,
            waiting: false,
            failed: false,
            error_code: None,
            retry_at: None,
            completed_at: None,
            order: 1,
        };
        let running_manual_collapsed = ShellAgentSession {
            worktree: wt_manual_collapsed.clone(),
            dispatch_id: Some("d-2".to_owned()),
            id: "s-2".to_owned(),
            ..running_default.clone()
        };
        sync_auto_expanded_worktrees(
            &mut shell.expanded_worktrees,
            &mut shell.auto_expanded_running,
            &[running_default.clone(), running_manual_collapsed],
        );
        assert!(shell.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_default)));
        assert!(
            shell
                .expanded_worktrees
                .iter()
                .any(|p| draw::same_path(p, &wt_manual_collapsed))
        );

        hit_action(&mut shell, HitTarget::ToggleWorktreeInput(repo_collapsed.clone()));
        assert!(!shell.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_collapsed)));

        hit_action(&mut shell, HitTarget::AddBotSession("bot-1".into()));
        assert!(!shell.bots_collapsed);
        assert!(!shell.bots[0].collapsed);

        // 即使在临时展开期间发生其他手动切换并落盘，也不得把临时展开写入持久化偏好。
        hit_action(&mut shell, HitTarget::ToggleProject(repo_other.clone()));

        let restarted = WincAdeShell::with_runtime_snapshot_with_prefs(
            AppWake::Noop,
            RuntimeClient::new(),
            snapshot.clone(),
            Some(prefs_path.clone()),
        );
        assert!(restarted.bots_collapsed);
        assert!(restarted.bots[0].collapsed);
        assert!(
            restarted
                .collapsed_projects
                .iter()
                .any(|p| draw::same_path(p, &repo_collapsed))
        );
        assert!(
            restarted
                .collapsed_projects
                .iter()
                .any(|p| draw::same_path(p, &repo_other))
        );
        assert!(
            !restarted
                .expanded_worktrees
                .iter()
                .any(|p| draw::same_path(p, &wt_default))
        );
        assert!(
            !restarted
                .expanded_worktrees
                .iter()
                .any(|p| draw::same_path(p, &wt_manual_collapsed))
        );
        assert!(
            restarted
                .expanded_worktrees
                .iter()
                .any(|p| draw::same_path(p, &wt_manual_expanded))
        );

        // 运行中自动展开后用户手动收起：同一轮不再弹回，且重启后仍保持折叠。
        let mut shell2 = restarted;
        sync_auto_expanded_worktrees(
            &mut shell2.expanded_worktrees,
            &mut shell2.auto_expanded_running,
            std::slice::from_ref(&running_default),
        );
        assert!(shell2.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_default)));
        hit_action(&mut shell2, HitTarget::ToggleWorktreeSessions(wt_default.clone()));
        sync_auto_expanded_worktrees(
            &mut shell2.expanded_worktrees,
            &mut shell2.auto_expanded_running,
            std::slice::from_ref(&running_default),
        );
        assert!(!shell2.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_default)));
        let restarted2 = WincAdeShell::with_runtime_snapshot_with_prefs(
            AppWake::Noop,
            RuntimeClient::new(),
            snapshot,
            Some(prefs_path),
        );
        assert!(
            !restarted2
                .expanded_worktrees
                .iter()
                .any(|p| draw::same_path(p, &wt_default))
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn refreshed_worktree_remove_and_reappear_restores_saved_expand_pref() {
        let raw_base = std::env::temp_dir().join(format!(
            "ade-wt-reappear-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&raw_base).unwrap();
        let base = winc_config::files::canonicalize(&raw_base).unwrap_or(raw_base);
        let bots_root = base.join("bots");
        let prefs_path = base.join("ade-nav-tree.json");
        let repo = base.join("repo");
        let wt_expanded = base.join("wt-expanded");
        let wt_collapsed = base.join("wt-collapsed");
        let wt_default = base.join("wt-default");
        let wt_auto = base.join("wt-auto");
        std::fs::create_dir_all(&bots_root).unwrap();
        std::fs::create_dir_all(&repo).unwrap();

        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "test"]);
        git(&["config", "user.email", "test@example.com"]);
        std::fs::write(repo.join("README.md"), "init\n").unwrap();
        git(&["add", "README.md"]);
        git(&["commit", "-m", "init"]);
        for branch in ["feat-exp", "feat-col", "feat-def", "feat-auto"] {
            git(&["branch", branch]);
        }
        let add_worktrees = || {
            git(&["worktree", "add", wt_expanded.to_str().unwrap(), "feat-exp"]);
            git(&["worktree", "add", wt_collapsed.to_str().unwrap(), "feat-col"]);
            git(&["worktree", "add", wt_default.to_str().unwrap(), "feat-def"]);
            git(&["worktree", "add", wt_auto.to_str().unwrap(), "feat-auto"]);
        };
        let remove_worktrees = || {
            for wt in [&wt_expanded, &wt_collapsed, &wt_default, &wt_auto] {
                git(&["worktree", "remove", wt.to_str().unwrap()]);
            }
        };
        add_worktrees();

        let runtime = RuntimeClient::start_in_process(
            RuntimeConfig {
                state_path: None,
                host_managed_dispatch: true,
            },
            || {},
        );
        let mut snapshot = RuntimeSnapshot::default();
        snapshot.ui.bots_root = Some(bots_root);
        snapshot.ui.bots_repo_url = Some("https://example.com/bots.git".into());
        snapshot.ui.bots_auto_sync = false;
        snapshot.projects = vec![make_test_project(&repo, "repo", 1)];
        let mut shell = WincAdeShell::with_runtime_snapshot_with_prefs(
            AppWake::Noop,
            runtime,
            snapshot,
            Some(prefs_path.clone()),
        );

        let refresh_and_wait = |shell: &mut WincAdeShell,
                                expected_linked_len: usize,
                                expected_visible_len: usize| {
            shell
                .runtime
                .send(RuntimeCommand::ListWorktrees { repo: repo.clone() })
                .unwrap();
            shell.runtime.send(RuntimeCommand::Ping).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                shell_action(shell, |shell, ctx| {
                    let _ = shell.pump_runtime(ctx);
                });
                let snapshot_ready =
                    shell.snapshot.worktrees.get(&repo).is_some_and(|wts| {
                        if expected_linked_len == 0 {
                            // 主工作树单独存在时（无 .git/worktrees），git.worktrees() 返回空列表 []；
                            // 若 .git/worktrees 目录仍存在则可能返回仅含主树的单元素列表。
                            wts.is_empty()
                                || (wts.len() == 1 && draw::same_path(&wts[0].path, &repo))
                        } else {
                            wts.len() == expected_linked_len + 1
                                && wts.iter().any(|wt| draw::same_path(&wt.path, &repo))
                        }
                    });
                let ready = snapshot_ready
                    && shell
                        .visible_worktrees
                        .get(&repo)
                        .is_some_and(|wts| wts.len() == expected_visible_len)
                    && shell
                        .snapshot
                        .visible_worktrees
                        .get(&repo)
                        .is_some_and(|wts| wts.len() == expected_visible_len);
                if ready {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for linked={expected_linked_len} visible={expected_visible_len} worktrees; snapshot={:?} visible={:?} snapshot_visible={:?}",
                    shell.snapshot.worktrees.get(&repo),
                    shell.visible_worktrees.get(&repo),
                    shell.snapshot.visible_worktrees.get(&repo)
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let resolve_worktree = |shell: &WincAdeShell, target: &Path| {
            shell
                .snapshot
                .worktrees
                .get(&repo)
                .and_then(|wts| wts.iter().find(|wt| draw::same_path(&wt.path, target)))
                .map(|wt| wt.path.clone())
                .unwrap_or_else(|| {
                    panic!(
                        "worktree {} missing from snapshot: {:?}",
                        target.display(),
                        shell.snapshot.worktrees.get(&repo)
                    )
                })
        };

        // 1) 首次真实刷新加载主工作树与 4 个附属工作树；无会话时默认仅主工作树可见。
        refresh_and_wait(&mut shell, 4, 1);
        assert!(
            shell
                .visible_worktrees
                .get(&repo)
                .is_some_and(|wts| wts.len() == 1 && draw::same_path(&wts[0], &repo)),
            "first refresh should default visible worktrees to main repo only: {:?}",
            shell.visible_worktrees.get(&repo)
        );
        let wt_expanded_path = resolve_worktree(&shell, &wt_expanded);
        let wt_collapsed_path = resolve_worktree(&shell, &wt_collapsed);
        let wt_default_path = resolve_worktree(&shell, &wt_default);
        let wt_auto_path = resolve_worktree(&shell, &wt_auto);

        // 模拟用户打开工作树菜单并逐项勾选显示 4 个附属工作树（复用运行时返回的真实路径）。
        hit_action(&mut shell, HitTarget::ToggleWorktreeMenu(repo.clone()));
        for wt_path in [
            &wt_expanded_path,
            &wt_collapsed_path,
            &wt_default_path,
            &wt_auto_path,
        ] {
            hit_action(
                &mut shell,
                HitTarget::ToggleWorktreeVisibility(repo.clone(), wt_path.clone()),
            );
        }
        hit_action(&mut shell, HitTarget::ClosePopovers);
        shell.runtime.send(RuntimeCommand::Ping).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            shell_action(&mut shell, |shell, ctx| {
                let _ = shell.pump_runtime(ctx);
            });
            let ready = shell
                .visible_worktrees
                .get(&repo)
                .is_some_and(|wts| wts.len() == 5)
                && shell
                    .snapshot
                    .visible_worktrees
                    .get(&repo)
                    .is_some_and(|wts| wts.len() == 5);
            if ready {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for toggled worktrees to become visible; visible={:?} snapshot_visible={:?}",
                shell.visible_worktrees.get(&repo),
                shell.snapshot.visible_worktrees.get(&repo)
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        // 2) 手动展开 wt_expanded，手动折叠 wt_collapsed，wt_default 维持默认，wt_auto 仅运行时临时展开。
        hit_action(
            &mut shell,
            HitTarget::ToggleWorktreeSessions(wt_expanded_path.clone()),
        );
        hit_action(
            &mut shell,
            HitTarget::ToggleWorktreeSessions(wt_collapsed_path.clone()),
        );
        hit_action(
            &mut shell,
            HitTarget::ToggleWorktreeSessions(wt_collapsed_path.clone()),
        );
        let running_auto = ShellAgentSession {
            bot_id: None,
            dispatch_id: Some("d-auto".to_owned()),
            worktree: wt_auto_path.clone(),
            backend_key: "codex",
            id: "s-auto".to_owned(),
            title: "auto".to_owned(),
            active: false,
            selected_in_worktree: false,
            running: true,
            waiting: false,
            failed: false,
            error_code: None,
            retry_at: None,
            completed_at: None,
            order: 1,
        };
        sync_auto_expanded_worktrees(
            &mut shell.expanded_worktrees,
            &mut shell.auto_expanded_running,
            &[running_auto],
        );
        assert!(
            shell
                .expanded_worktrees
                .iter()
                .any(|p| draw::same_path(p, &wt_expanded))
        );
        assert!(
            shell
                .expanded_worktrees
                .iter()
                .any(|p| draw::same_path(p, &wt_auto))
        );
        assert!(
            !shell
                .expanded_worktrees
                .iter()
                .any(|p| draw::same_path(p, &wt_collapsed))
        );
        assert!(
            !shell
                .expanded_worktrees
                .iter()
                .any(|p| draw::same_path(p, &wt_default))
        );

        // 3) 真实移除工作树并刷新：可见列表与内存展开集合均清除，磁盘偏好仍保留 wt_expanded。
        remove_worktrees();
        refresh_and_wait(&mut shell, 0, 1);
        assert!(
            shell
                .visible_worktrees
                .get(&repo)
                .is_some_and(|wts| wts.len() == 1 && draw::same_path(&wts[0], &repo))
        );
        assert!(
            !shell
                .expanded_worktrees
                .iter()
                .any(|p| draw::same_path(p, &wt_expanded))
        );
        assert!(
            !shell
                .expanded_worktrees
                .iter()
                .any(|p| draw::same_path(p, &wt_auto))
        );
        assert_eq!(
            nav_tree_prefs::NavTreePrefs::load(&prefs_path).worktree_expanded(&wt_expanded),
            Some(true)
        );
        assert_eq!(
            nav_tree_prefs::NavTreePrefs::load(&prefs_path).worktree_expanded(&wt_collapsed),
            Some(false)
        );

        // 4) 同路径重新添加工作树并再次真实刷新：当前进程直接恢复已保存的展开偏好，临时/折叠/默认项保持折叠。
        add_worktrees();
        refresh_and_wait(&mut shell, 4, 5);
        for target in [&repo, &wt_expanded, &wt_collapsed, &wt_default, &wt_auto] {
            assert!(
                shell
                    .visible_worktrees
                    .get(&repo)
                    .is_some_and(|wts| wts.iter().any(|p| draw::same_path(p, target))),
                "expected {} in visible_worktrees after reappear: {:?}",
                target.display(),
                shell.visible_worktrees.get(&repo)
            );
        }
        assert!(
            shell
                .expanded_worktrees
                .iter()
                .any(|p| draw::same_path(p, &wt_expanded)),
            "reappeared worktree should restore saved expanded preference without restart"
        );
        assert!(
            !shell
                .expanded_worktrees
                .iter()
                .any(|p| draw::same_path(p, &wt_collapsed))
        );
        assert!(
            !shell
                .expanded_worktrees
                .iter()
                .any(|p| draw::same_path(p, &wt_default))
        );
        assert!(
            !shell
                .expanded_worktrees
                .iter()
                .any(|p| draw::same_path(p, &wt_auto))
        );

        shell.runtime.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn save_nav_tree_prefs_failure_emits_notice() {
        let base = std::env::temp_dir().join(format!(
            "ade-nav-tree-save-err-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let bots_root = base.join("bots");
        std::fs::create_dir_all(&bots_root).unwrap();
        // 用普通文件占据父路径，确保 save() 在任何权限下都会稳定失败。
        let blocking_file = base.join("not-a-dir");
        std::fs::write(&blocking_file, "block").unwrap();
        let unwritable_prefs = blocking_file.join("ade-nav-tree.json");
        let wt = base.join("wt");

        let mut snapshot = RuntimeSnapshot::default();
        snapshot.ui.bots_root = Some(bots_root);
        snapshot.ui.bots_repo_url = Some("https://example.com/bots.git".into());
        snapshot.ui.bots_auto_sync = false;

        let mut shell = WincAdeShell::with_runtime_snapshot_with_prefs(
            AppWake::Noop,
            RuntimeClient::new(),
            snapshot,
            Some(unwritable_prefs),
        );

        struct Clipboard;
        impl winc_app::shell::ShellClipboard for Clipboard {
            fn get_text(&mut self) -> Option<String> {
                None
            }
            fn set_text(&mut self, _: String) {}
        }
        let mut clipboard = Clipboard;
        let mut actions = winc_app::shell::HostActions::default();
        shell.handle_hit(
            HitTarget::ToggleWorktreeSessions(wt.clone()),
            &mut HostContext {
                viewport: (1200.0, 800.0),
                scale_factor: 1.0,
                controls_left_inset: 0.0,
                controls_right_inset: 0.0,
                palette: &winc_theme::DARK,
                fonts: Default::default(),
                clipboard: &mut clipboard,
                agent_sessions: &[],
                agent_client_order: &[],
                agent_quotas: &[],
                editor_lock: None,
                git: Default::default(),
                proxy: None,
                actions: &mut actions,
            },
        );
        assert!(
            shell
                .expanded_worktrees
                .iter()
                .any(|p| draw::same_path(p, &wt))
        );
        assert!(
            actions
                .notices
                .iter()
                .any(|msg| msg.contains("导航树偏好保存失败")),
            "expected save failure notice, got: {:?}",
            actions.notices
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    fn make_test_item(id: &str, from: &str, to: &str, status: BotItemStatus) -> BotItemRecord {
        BotItemRecord {
            id: id.to_owned(),
            from_bot: from.to_owned(),
            to_bot: to.to_owned(),
            worktree: None,
            branch: None,
            kind: winc_ade_runtime::BotItemKind::Review,
            status,
            title: format!("Item {id}"),
            verdict: None,
            note: String::new(),
            version: 1,
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn delivery_self_review_auto_then_manual_push() {
        exercise_delivery("low");
    }

    #[test]
    fn delivery_high_requires_confirmation_and_retries_failed_retest() {
        exercise_delivery("high");
    }

    #[test]
    fn delivery_tick_rejects_rust_tests_once() {
        exercise_delivery("script");
    }

    #[test]
    fn delivery_static_resources_and_reviewed_changes() {
        for sample in ["resources", "reviewed", "danger", "stale", "missing"] {
            exercise_delivery(sample)
        }
    }

    fn exercise_delivery(sample: &str) {
        let risk = if sample == "high" { "high" } else { "low" };
        let code = matches!(sample, "reviewed" | "danger" | "stale" | "missing");
        let independent = code || risk == "high";
        let mut shell = sync_test_shell();
        let dir = std::env::temp_dir().join(format!(
            "ade-fixture-{sample}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let repo = dir.join("repo");
        let run = |cwd: &Path, exe: &str, args: &[&str]| {
            let output = std::process::Command::new(exe)
                .current_dir(cwd)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{exe} {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };
        run(&dir, "git", &["init", "-b", "base", "repo"]);
        run(&dir, "git", &["init", "--bare", "remote.git"]);
        let git = |args: &[&str]| run(&repo, "git", args);
        git(&["config", "user.name", "fixture"]);
        git(&["config", "user.email", "test@example.invalid"]);
        git(&["config", "commit.gpgsign", "false"]);
        git(&[
            "remote",
            "add",
            "origin",
            dir.join("remote.git").to_str().unwrap(),
        ]);
        std::fs::create_dir(repo.join("src")).unwrap();
        std::fs::write(
            repo.join("src/lib.rs"),
            r#"#[test] fn verify() {
            assert!(!std::path::Path::new("target/fail-retest").exists());
        }"#,
        )
        .unwrap();
        std::fs::write(repo.join(".gitignore"), "target/").unwrap();
        std::fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname='fixture'\nversion='0.1.0'\nedition='2021'\n",
        )
        .unwrap();
        run(&repo, "cargo", &["generate-lockfile", "--offline"]);
        git(&["add", "."]);
        if code {
            std::fs::write(
                repo.join("src/layout.rs"),
                "fn layout() {\n    let padding = 1;\n}\n",
            )
            .unwrap();
            git(&["add", "."]);
        }
        git(&["commit", "-m", "base"]);
        let base = git(&["rev-parse", "HEAD"]);
        git(&["switch", "-c", "topic"]);
        std::fs::write(repo.join("README.md"), "change").unwrap();
        git(&["add", "."]);
        if sample == "script" {
            std::fs::create_dir(repo.join("tests")).unwrap();
            std::fs::write(
                repo.join("tests/probe.rs"),
                r#"compile_error!("must never run");"#,
            )
            .unwrap();
            git(&["add", "."]);
        }
        if sample == "resources" {
            for (dir, name, content) in [
                ("locales", "zh-CN.ftl", "save = 保存"),
                ("styles", "panel.css", ".panel {\n color: #abc;\n}"),
            ] {
                std::fs::create_dir(repo.join(dir)).unwrap();
                std::fs::write(repo.join(dir).join(name), content).unwrap();
            }
            git(&["add", "."]);
        }
        if code {
            std::fs::write(
                repo.join("src/layout.rs"),
                "fn layout() {\n    let padding = 2;\n}\n",
            )
            .unwrap();
            std::fs::create_dir(repo.join("tests")).unwrap();
            let body = if sample == "danger" {
                "std::process::Command::new(\"sh\").spawn().unwrap();"
            } else {
                "assert_eq!(1, 1);"
            };
            std::fs::write(
                repo.join("tests/layout.rs"),
                format!("#[test]\nfn test_layout() {{\n    {body}\n}}\n"),
            )
            .unwrap();
            git(&["add", "."]);
        }
        git(&["commit", "-m", "docs"]);
        let sha = git(&["rev-parse", "HEAD"]);
        git(&["switch", "base"]);
        let mut item = make_test_item("item-1", "architect", "architect", BotItemStatus::Open);
        item.kind = BotItemKind::Merge;
        let proof = format!(
            r#"{{"sha":"{sha}","risk":"{risk}","tests":true,"build":true,"evidence":"fixture"}}"#
        );
        item.note = format!(
            r#"{{"repo":"{}","source":"topic","target":"base","review":"item-0","proof":{proof}}}"#,
            repo.display().to_string().replace('\\', "\\\\")
        );
        if independent {
            item.to_bot = "reviewer".into();
        }
        let wt = dir.join("topic");
        git(&["worktree", "add", wt.to_str().unwrap(), "topic"]);
        item.worktree = Some(wt.clone());
        item.branch = Some("topic".into());
        let mut review = item.clone();
        review.id = "item-0".into();
        review.kind = BotItemKind::Task;
        review.status = BotItemStatus::Done;
        review.verdict = Some(winc_ade_runtime::BotItemVerdict::Pass);
        review.note = proof;
        if independent {
            review.kind = BotItemKind::Review;
        }
        shell
            .snapshot
            .dispatches
            .push(winc_ade_runtime::DispatchRecord {
                id: "dispatch".into(),
                repo: repo.clone(),
                branch: "topic".into(),
                base_ref: Some("base".into()),
                worktree: wt.clone(),
                backend: Backend::Codex,
                brief: String::new(),
                from_bot: Some("architect".into()),
                model: None,
                effort: None,
                permissions: None,
                fallback_backends: vec![],
                session_id: "worker".into(),
                status: winc_ade_runtime::DispatchStatus::Completed,
                summary: None,
                error_code: None,
                retry_at: None,
                requested_backend: None,
                fallback_reason: None,
                created_at: 0,
                updated_at: 1,
            });
        shell.snapshot.bots.push(BotRecord {
            id: "architect".into(),
            name: "Architect".into(),
            avatar: None,
            color: None,
            backend: Backend::Codex,
            workspace_dir: None,
            system_prompt: String::new(),
            memory_enabled: true,
            sessions: vec![],
            created_at: 0,
        });
        if independent {
            let mut reviewer = shell.snapshot.bots[0].clone();
            reviewer.id = "reviewer".into();
            shell.snapshot.bots.push(reviewer);
        }
        shell.snapshot.items = vec![item, review];
        if code {
            let review = &mut shell.snapshot.items[1];
            review.updated_at = 2;
            let scope = format!(
                r#""dispatch":"dispatch","session":"worker","target":"base","base":"{base}""#
            );
            review.note.pop();
            review
                .note
                .push_str(&format!(r#",{scope},"acceptance":"item-2"}}"#));
            let mut a = review.clone();
            a.id = "item-2".into();
            a.kind = BotItemKind::Task;
            a.to_bot = a.from_bot.clone();
            let accepted = if sample == "stale" { &base } else { &sha };
            a.note = format!(
                r#"{{{scope},"sha":"{accepted}","accepted":true,"validation":"checked fixture results"}}"#
            );
            if sample != "missing" {
                shell.snapshot.items.push(a)
            }
        }
        shell
            .snapshot
            .projects
            .push(winc_ade_runtime::ProjectRecord {
                root: repo.clone(),
                name: "fixture".into(),
                last_opened_at: 0,
                color: None,
                backend: None,
            });
        shell.ledger_path = Some(dir.join("delivery.json"));
        let drain = |shell: &mut WincAdeShell| {
            let until = Instant::now() + Duration::from_secs(60);
            loop {
                shell_action(shell, |s, ctx| {
                    s.on_wake(ctx);
                });
                if shell.delivery_rx.is_none() {
                    break;
                }
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        if risk == "low" {
            drain(&mut shell);
            assert!(shell.ledger.entries.is_empty());
            shell.snapshot.bots[0].workspace_dir = Some(repo.clone());
            shell.ledger.settings.0[0] = false;
            drain(&mut shell);
            assert!(shell.ledger.entries.is_empty());
            shell.ledger.settings.0[0] = true;
            let projects = std::mem::take(&mut shell.snapshot.projects);
            drain(&mut shell);
            assert!(shell.ledger.entries.is_empty());
            shell.snapshot.projects = projects;
            shell.snapshot.dispatches[0].status = winc_ade_runtime::DispatchStatus::Failed;
            drain(&mut shell);
            assert!(shell.ledger.entries.is_empty());
            shell.snapshot.dispatches[0].status = winc_ade_runtime::DispatchStatus::Completed;
            drain(&mut shell);
            if code || sample == "resources" {
                let progress = &shell.ledger.entries["item-1"];
                if matches!(sample, "danger" | "missing" | "stale") {
                    assert_eq!(git(&["rev-parse", "HEAD"]), base);
                    assert!(
                        !progress.merged && progress.error.contains("待人工决策"),
                        "{progress:?}"
                    );
                } else {
                    assert!(
                        progress.merged && progress.tested && !progress.pushed,
                        "{progress:?}"
                    );
                    assert_eq!(git(&["rev-parse", "HEAD"]), sha);
                }
                assert!(!wt.join("target").exists() && !repo.join("target").exists());
                std::fs::remove_dir_all(dir).unwrap();
                return;
            }
            if sample == "script" {
                assert_ne!(git(&["rev-parse", "HEAD"]), sha);
                assert!(shell.ledger.entries["item-1"].error.contains("独立审查"));
                assert!(shell.ledger.accepted.is_empty() && !wt.join("target").exists());
                shell.auto_checked.clear();
                shell_action(&mut shell, |s, ctx| s.on_wake(ctx));
                assert!(shell.delivery_rx.is_none());
                std::fs::remove_dir_all(dir).unwrap();
                return;
            }
            assert_eq!(git(&["rev-parse", "HEAD"]), sha);
            assert!(!wt.join("target").exists() && !repo.join("target").exists());
        } else {
            hit_action(&mut shell, HitTarget::DeliveryDiff("item-1".into()));
            assert!(shell.diff_open && shell.right_mode == RightPaneMode::Tools);
            assert_eq!(shell.selected_worktree.as_ref(), Some(&wt));
            drain(&mut shell);
            hit_action(
                &mut shell,
                HitTarget::Deliver("item-1".into(), 1, Some(false)),
            );
            assert!(shell.delivery_rx.is_none());
            assert_ne!(git(&["rev-parse", "HEAD"]), sha);
            hit_action(&mut shell, HitTarget::AcceptDelivery("item-1".into(), 1));
            drain(&mut shell);
        }
        assert!(shell.ledger.accepted.contains_key("item-1"));
        if risk == "high" {
            assert_ne!(git(&["rev-parse", "HEAD"]), sha);
            let marker = repo.join("target/fail-retest");
            std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
            std::fs::write(&marker, "").unwrap();
            hit_action(
                &mut shell,
                HitTarget::Deliver("item-1".into(), 1, Some(true)),
            );
            drain(&mut shell);
            let failed = &shell.ledger.entries["item-1"];
            assert!(failed.merged && !failed.tested && !failed.pushed && !failed.error.is_empty());
            std::fs::remove_file(marker).unwrap();
            hit_action(
                &mut shell,
                HitTarget::Deliver("item-1".into(), 1, Some(false)),
            );
            drain(&mut shell);
        }
        let progress = &shell.ledger.entries["item-1"];
        assert!(
            progress.merged && progress.tested && !progress.pushed,
            "{progress:?}"
        );
        assert!(git(&["ls-remote", "origin"]).is_empty());
        hit_action(
            &mut shell,
            HitTarget::Deliver("item-1".into(), 1, Some(true)),
        );
        drain(&mut shell);
        assert!(
            Ledger::load(shell.ledger_path.as_ref().unwrap())
                .unwrap()
                .entries["item-1"]
                .pushed
        );
        assert!(git(&["ls-remote", "origin", "refs/heads/base"]).starts_with(&sha));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn delivery_plan_hit_creates_task_and_settings_round_trip() {
        let mut shell = sync_test_shell();
        let dir = shell.snapshot.ui.bots_root.clone().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("delivery.json");
        shell.ledger_path = Some(path.clone());
        hit_action(&mut shell, HitTarget::DeliverySetting(1));
        assert_eq!(
            Ledger::load(&path).unwrap().settings.0,
            [true, true, true, true, true]
        );
        shell.runtime = RuntimeClient::start_in_process(
            RuntimeConfig {
                state_path: None,
                host_managed_dispatch: true,
            },
            || {},
        );
        shell
            .runtime
            .send(RuntimeCommand::CreateBotItem(
                winc_ade_runtime::BotItemRequest {
                    from_bot: "dev".into(),
                    to_bot: "lead".into(),
                    worktree: None,
                    branch: None,
                    kind: BotItemKind::Plan,
                    title: "plan".into(),
                    note: "details".into(),
                },
            ))
            .unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while shell.runtime.snapshot().items.is_empty() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        shell.snapshot = shell.runtime.snapshot();
        let id = shell.snapshot.items[0].id.clone();
        hit_action(&mut shell, HitTarget::ApprovePlan(id.clone(), 2));
        hit_action(&mut shell, HitTarget::ApprovePlan(id, 1));
        while shell.runtime.snapshot().items.len() < 2 {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        let snap = shell.runtime.snapshot();
        assert_eq!(snap.items[0].kind, BotItemKind::Task);
        assert_eq!(snap.items[0].to_bot, "dev");
        assert!(
            snap.inbox
                .iter()
                .any(|i| i.session_id == format!("item:{}", snap.items[0].id))
        );
        assert_eq!(snap.items[1].status, BotItemStatus::Done);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn delivery_navigation_hides_session() {
        let mut shell = sync_test_shell();
        assert!(matches!(
            hit_action(&mut shell, HitTarget::SelectView(MainView::Delivery)),
            Some(ShellAgentAction::Hide)
        ));
        assert_eq!(shell.view, MainView::Delivery);
        let mut i = make_test_item("one", "a", "b", BotItemStatus::Open);
        i.kind = BotItemKind::Merge;
        let mut ledger = Ledger::default();
        let mut plan = i.clone();
        plan.id = "plan".into();
        plan.kind = BotItemKind::Plan;
        plan.to_bot = "a".into();
        let task = make_test_item("review", "a", "b", BotItemStatus::Open);
        assert_eq!(
            pending_counts(&[i.clone(), plan, task]),
            BTreeMap::from([("a".into(), 1), ("b".into(), 1)])
        );
        ledger.entries.entry(i.id.clone()).or_default().merged = true;
        assert!(count_open_items_by_bot(&effective_items(&[i], &ledger)).is_empty());
    }
    #[test]
    fn delivery_dismiss_restore_and_missing_worktree_error() {
        let dir = std::env::temp_dir().join(format!(
            "ade-delivery-dismiss-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let missing_wt = dir.join("deleted-worktree");
        let sha = "a".repeat(40);
        let mut shell = sync_test_shell();
        shell.ledger_path = Some(dir.join("ade-delivery.json"));
        shell.snapshot.projects.push(winc_ade_runtime::ProjectRecord {
            root: repo.clone(),
            name: "repo".into(),
            last_opened_at: 0,
            color: None,
            backend: None,
        });
        let mut merge = make_test_item("item-m", "bot-a", "bot-b", BotItemStatus::Open);
        merge.kind = BotItemKind::Merge;
        merge.worktree = Some(missing_wt.clone());
        merge.branch = Some("topic".into());
        merge.note = format!(
            r#"{{"repo":"{}","source":"topic","target":"main","review":"item-r","proof":{{"sha":"{sha}","risk":"medium","tests":true,"build":true,"evidence":"ok"}}}}"#,
            repo.display()
        );
        shell.snapshot.items.push(merge.clone());
        shell.snapshot.dispatches.push(DispatchRecord {
            id: "d-1".into(),
            repo: repo.clone(),
            branch: "topic".into(),
            base_ref: Some("main".into()),
            worktree: missing_wt,
            backend: Backend::Codex,
            brief: String::new(),
            from_bot: Some("bot-a".into()),
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: vec![],
            session_id: "s-1".into(),
            status: DispatchStatus::Completed,
            summary: None,
            error_code: None,
            retry_at: None,
            requested_backend: None,
            fallback_reason: None,
            created_at: 0,
            updated_at: 1,
        });

        // 1. 缺失工作树点击「查看变更」会持久化错误提示，不会静默失败。
        hit_action(&mut shell, HitTarget::DeliveryDiff("item-m".into()));
        let err = &shell.ledger.entries["item-m"].error;
        assert!(err.contains("不存在") && err.contains("关闭/归档"), "{err}");

        // 2. 点击「关闭/归档」会从待决移除并写入账本。
        hit_action(&mut shell, HitTarget::DismissDelivery("item-m".into(), 1));
        assert!(shell.ledger.dismissed.contains_key("item-m"));
        assert!(!shell.ledger.entries.contains_key("item-m"));
        assert_eq!(
            effective_items(&shell.snapshot.items, &shell.ledger)[0].status,
            BotItemStatus::Done
        );

        // 3. 重新加载账本后仍保持归档状态。
        let reloaded = Ledger::load(shell.ledger_path.as_ref().unwrap()).unwrap();
        assert!(reloaded.is_closed("item-m"));

        // 4. 点击「恢复待决」可无损恢复为待决。
        hit_action(&mut shell, HitTarget::RestoreDelivery("item-m".into()));
        assert!(!shell.ledger.dismissed.contains_key("item-m"));
        assert_eq!(
            effective_items(&shell.snapshot.items, &shell.ledger)[0].status,
            BotItemStatus::Open
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn partition_bot_items_groups_by_active_bot() {
        let items = vec![
            make_test_item("1", "bot-a", "bot-b", BotItemStatus::Open),
            make_test_item("2", "bot-b", "bot-a", BotItemStatus::Open),
            make_test_item("3", "bot-c", "bot-d", BotItemStatus::Open),
            make_test_item("4", "bot-a", "bot-b", BotItemStatus::Done),
            make_test_item("5", "bot-b", "bot-a", BotItemStatus::Cancelled),
            make_test_item("6", "bot-c", "bot-d", BotItemStatus::Done),
        ];

        let g = partition_bot_items(&items, Some("bot-b"));
        fn ids<'a>(v: &[&'a BotItemRecord]) -> Vec<&'a str> {
            v.iter().map(|i| i.id.as_str()).collect()
        }
        assert_eq!(ids(&g.received), vec!["1"]);
        assert_eq!(ids(&g.outgoing), vec!["2"]);
        assert_eq!(ids(&g.done), vec!["4", "5"]);

        let all = partition_bot_items(&items, None);
        assert_eq!(ids(&all.received), vec!["1", "2", "3"]);
        assert!(all.outgoing.is_empty());
        assert_eq!(ids(&all.done), vec!["4", "5", "6"]);
    }

    #[test]
    fn count_open_items_by_bot_counts_only_open_by_to_bot() {
        let items = vec![
            make_test_item("1", "bot-a", "bot-b", BotItemStatus::Open),
            make_test_item("2", "bot-c", "bot-b", BotItemStatus::Open),
            make_test_item("3", "bot-b", "bot-a", BotItemStatus::Open),
            make_test_item("4", "bot-a", "bot-b", BotItemStatus::Done),
            make_test_item("5", "bot-a", "bot-c", BotItemStatus::Cancelled),
        ];

        let counts = count_open_items_by_bot(&items);
        assert_eq!(counts.get("bot-b"), Some(&2));
        assert_eq!(counts.get("bot-a"), Some(&1));
        assert_eq!(counts.get("bot-c"), None);
    }

    #[test]
    fn partition_bot_dispatches_filters_and_sorts_desc() {
        fn make_dispatch(id: &str, from_bot: Option<&str>, updated_at: u64) -> DispatchRecord {
            DispatchRecord {
                id: id.to_owned(),
                repo: PathBuf::from("/repo"),
                branch: format!("branch-{id}"),
                base_ref: None,
                worktree: PathBuf::from(format!("/repo.worktrees/{id}")),
                backend: Backend::Codex,
                brief: "brief".to_owned(),
                from_bot: from_bot.map(str::to_owned),
                model: None,
                effort: None,
                permissions: None,
                fallback_backends: Vec::new(),
                session_id: format!("s-{id}"),
                status: DispatchStatus::Running,
                summary: None,
                error_code: None,
                retry_at: None,
                requested_backend: None,
                fallback_reason: None,
                created_at: updated_at,
                updated_at,
            }
        }

        let dispatches = vec![
            make_dispatch("d-1", Some("bot-a"), 100),
            make_dispatch("d-2", Some("bot-b"), 300),
            make_dispatch("d-3", Some("bot-a"), 200),
            make_dispatch("d-4", Some("bot-a"), 200),
            make_dispatch("d-5", None, 250),
        ];

        let a_ids: Vec<&str> = partition_bot_dispatches(&dispatches, Some("bot-a"))
            .into_iter()
            .map(|d| d.id.as_str())
            .collect();
        assert_eq!(a_ids, vec!["d-4", "d-3", "d-1"]);

        let all_ids: Vec<&str> = partition_bot_dispatches(&dispatches, None)
            .into_iter()
            .map(|d| d.id.as_str())
            .collect();
        assert_eq!(all_ids, vec!["d-2", "d-5", "d-4", "d-3", "d-1"]);
    }

    #[test]
    fn scope_bot_panel_data_returns_empty_when_no_active_bot() {
        fn make_dispatch(id: &str, from_bot: Option<&str>, updated_at: u64) -> DispatchRecord {
            DispatchRecord {
                id: id.to_owned(),
                repo: PathBuf::from("/repo"),
                branch: format!("branch-{id}"),
                base_ref: None,
                worktree: PathBuf::from(format!("/repo.worktrees/{id}")),
                backend: Backend::Codex,
                brief: "brief".to_owned(),
                from_bot: from_bot.map(str::to_owned),
                model: None,
                effort: None,
                permissions: None,
                fallback_backends: Vec::new(),
                session_id: format!("s-{id}"),
                status: DispatchStatus::Running,
                summary: None,
                error_code: None,
                retry_at: None,
                requested_backend: None,
                fallback_reason: None,
                created_at: updated_at,
                updated_at,
            }
        }

        let items = vec![
            make_test_item("1", "bot-a", "bot-b", BotItemStatus::Open),
            make_test_item("2", "bot-b", "bot-a", BotItemStatus::Open),
        ];
        let dispatches = vec![
            make_dispatch("d-1", Some("bot-a"), 100),
            make_dispatch("d-2", Some("bot-b"), 200),
        ];
        let mut sessions = vec![
            ShellAgentSession {
                worktree: PathBuf::from("/wt-a"),
                bot_id: Some("bot-a".to_owned()),
                dispatch_id: None,
                backend_key: "codex",
                id: "s-a".to_owned(),
                title: "A".to_owned(),
                active: false,
                selected_in_worktree: false,
                running: false,
                waiting: false,
                failed: false,
                error_code: None,
                retry_at: None,
                order: 1,
                completed_at: None,
            },
            ShellAgentSession {
                worktree: PathBuf::from("/wt-b"),
                bot_id: Some("bot-b".to_owned()),
                dispatch_id: None,
                backend_key: "codex",
                id: "s-b".to_owned(),
                title: "B".to_owned(),
                active: false,
                selected_in_worktree: false,
                running: false,
                waiting: false,
                failed: false,
                error_code: None,
                retry_at: None,
                order: 2,
                completed_at: None,
            },
        ];

        let (empty_items, empty_dispatches, empty_sessions) =
            scope_bot_panel_data(&items, &dispatches, &sessions, None);
        assert!(empty_items.received.is_empty());
        assert!(empty_items.outgoing.is_empty());
        assert!(empty_items.done.is_empty());
        assert!(empty_dispatches.is_empty());
        assert!(empty_sessions.is_empty());

        let (a_items, a_dispatches, a_sessions) =
            scope_bot_panel_data(&items, &dispatches, &sessions, Some("bot-a"));
        assert_eq!(a_items.received.len(), 1);
        assert_eq!(a_items.received[0].id, "2");
        assert_eq!(a_items.outgoing.len(), 1);
        assert_eq!(a_items.outgoing[0].id, "1");
        assert_eq!(a_dispatches.len(), 1);
        assert_eq!(a_dispatches[0].id, "d-1");
        assert_eq!(a_sessions.len(), 1);
        assert_eq!(a_sessions[0].id, "s-a");
        let mut worker = sample_session(
            Path::new("/repo.worktrees/d-1"),
            None,
            "worker-a",
            false,
            true,
            3,
        );
        worker.dispatch_id = Some("d-1".into());
        worker.waiting = true;
        let mut other_worker = worker.clone();
        other_worker.id = "worker-b".into();
        other_worker.dispatch_id = Some("d-2".into());
        sessions.extend([worker, other_worker]);
        let (_, _, a_sessions) =
            scope_bot_panel_data(&items, &dispatches, &sessions, Some("bot-a"));
        assert_eq!(
            a_sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            vec!["s-a", "worker-a"]
        );
        assert_eq!(a_sessions.iter().filter(|s| s.waiting).count(), 1);
    }

    #[test]
    fn validate_active_bot_id_clears_deleted_bot() {
        let bots = vec![BotRecord {
            id: "bot-a".to_owned(),
            name: "Bot A".to_owned(),
            backend: Backend::Codex,
            avatar: None,
            color: None,
            workspace_dir: None,
            system_prompt: String::new(),
            memory_enabled: false,
            sessions: Vec::new(),
            created_at: 0,
        }];
        assert_eq!(validate_active_bot_id(Some("bot-a"), &bots), Some("bot-a"));
        assert_eq!(validate_active_bot_id(Some("bot-deleted"), &bots), None);
        assert_eq!(validate_active_bot_id(None, &bots), None);
    }

    #[test]
    fn home_click_preview_and_editor_respect_managed_files() {
        let mut shell = sync_test_shell();
        let root = shell.active_bots_root();
        std::fs::create_dir_all(&root).unwrap();
        let soul = root.join("SOUL.md");
        let managed = root.join("bot.json");
        std::fs::write(&soul, "role").unwrap();
        std::fs::write(&managed, "{}").unwrap();
        shell.bot_panel_tab = BotPanelTab::Files;
        shell.bot_home_files_cache = shell.home_tree.list(&root);
        with_test_context(|ctx| {
            shell.handle_hit(HitTarget::OpenBotFile(soul.clone()), ctx);
            assert!(ctx.actions.open_file.is_none());
            shell.home_tree.pending.as_mut().unwrap().1 -= Duration::from_secs(1);
            shell.on_wake(ctx);
            assert_eq!(shell.bot_file_preview.take().unwrap().content, "role");
            shell.handle_hit(HitTarget::HomeEditor(managed), ctx);
            assert!(ctx.actions.open_file.is_none());
            for _ in 0..2 {
                shell.handle_hit(HitTarget::OpenBotFile(soul.clone()), ctx);
            }
            assert_eq!(ctx.actions.open_file.as_ref().unwrap().0, soul);
        });
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn collect_bot_home_files_orders_and_skips_missing() {
        let base = std::env::temp_dir().join(format!(
            "winc-ade-bot-home-files-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let rec = BotRecord {
            id: "bot-test".to_owned(),
            name: "测试 Bot".to_owned(),
            avatar: None,
            color: None,
            backend: Backend::Codex,
            system_prompt: String::new(),
            workspace_dir: None,
            memory_enabled: true,
            sessions: Vec::new(),
            created_at: 0,
        };
        let paths = BotHomePaths::from_record(&base, &rec);
        std::fs::create_dir_all(&paths.memory_dir).expect("create memory dir");
        std::fs::create_dir_all(paths.skills_dir.join("zeta")).expect("create skill zeta");
        std::fs::create_dir_all(paths.skills_dir.join("alpha")).expect("create skill alpha");
        std::fs::create_dir_all(paths.skills_dir.join("empty")).expect("create empty skill");

        // Only create SOUL.md (leave MEMORY.md missing to ensure missing items are skipped).
        std::fs::write(&paths.soul_md, "# Soul").expect("write SOUL.md");
        std::fs::write(paths.memory_dir.join("b.md"), "b").expect("write b.md");
        std::fs::write(paths.memory_dir.join("a.md"), "a").expect("write a.md");
        std::fs::write(paths.memory_dir.join("ignore.txt"), "txt").expect("write ignore.txt");
        std::fs::write(paths.skills_dir.join("zeta").join("SKILL.md"), "z").expect("write z");
        std::fs::write(paths.skills_dir.join("alpha").join("SKILL.md"), "a").expect("write a");

        let files = collect_bot_home_files(&paths);
        assert_eq!(files.len(), 3);
        let mut tree = home_tree::HomeTree::default();
        tree.list(&paths.home_dir);
        for path in [
            &paths.memory_dir,
            &paths.skills_dir,
            &paths.skills_dir.join("alpha"),
        ] {
            tree.toggle(path.clone());
        }
        let expanded = tree.list(&paths.home_dir);
        assert!(
            expanded
                .iter()
                .any(|e| e.title == "ignore.txt" && e.group == BotHomeFileGroup::Memory)
        );
        assert_eq!(expanded.iter().filter(|e| e.title == "SKILL.md").count(), 1);
        assert!(expanded.iter().any(|e| e.title == "empty" && e.directory));
        let mut field = TextField::default();
        field.set_text("../escape");
        tree.edit = Some((HomeAction::File, paths.home_dir.clone(), field));
        assert!(tree.apply().is_err());
        tree.edit = Some((
            HomeAction::Delete,
            paths.memory_dir.clone(),
            TextField::default(),
        ));
        assert!(tree.apply().is_err());
        std::fs::write(&paths.agents_md, "managed").unwrap();
        tree.edit = Some((
            HomeAction::Delete,
            paths.agents_md.clone(),
            TextField::default(),
        ));
        assert!(tree.apply().is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn read_bot_file_preview_truncates_utf8_safely_and_handles_missing() {
        let base = std::env::temp_dir().join(format!(
            "winc-ade-bot-preview-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("create temp dir");

        let file = base.join("MEMORY.md");
        let text = "你好世界".repeat(10); // 120 bytes (3 bytes per char)
        std::fs::write(&file, &text).expect("write MEMORY.md");

        // 10 bytes cuts right inside the 4th CJK character (bytes 9..12).
        let preview = read_bot_file_preview(&file, 10);
        assert!(preview.truncated);
        assert_eq!(preview.title, "MEMORY.md");
        assert_eq!(preview.content, "你好世");

        let missing = read_bot_file_preview(&base.join("does-not-exist.md"), 64);
        assert!(!missing.truncated);
        assert!(missing.content.contains("无法读取文件"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn resolve_dispatch_source_tab_prefers_exact_source_or_falls_back() {
        let wt = PathBuf::from("/bot");
        let sessions = vec![
            sample_session(&wt, Some("bot-1"), "source", false, false, 1),
            sample_session(&wt, Some("bot-1"), "preferred", true, true, 2),
        ];
        let target = DispatchSourceTab {
            bot_id: "bot-1".into(),
            worktree: wt,
            backend_key: sessions[0].backend_key.to_owned(),
            session_id: "source".into(),
        };
        assert_eq!(
            resolve_dispatch_source_tab(Some(&target), "bot-1", &sessions)
                .unwrap()
                .id,
            "source"
        );
        assert!(resolve_dispatch_source_tab(None, "bot-1", &sessions).is_none());
        assert!(resolve_dispatch_source_tab(Some(&target), "bot-2", &sessions).is_none());
        assert!(resolve_dispatch_source_tab(Some(&target), "bot-1", &sessions[1..]).is_none());
        let other_bot = vec![sample_session(
            &target.worktree,
            Some("bot-2"),
            "source",
            true,
            true,
            1,
        )];
        assert!(resolve_dispatch_source_tab(Some(&target), "bot-1", &other_bot).is_none());
    }

    #[test]
    fn compute_temp_worktrees_marks_linked_dispatch_and_skips_main_repo() {
        let repo = PathBuf::from("/repo");
        let wt = PathBuf::from("/repo.worktrees/task-1");
        let dispatches = vec![
            winc_ade_runtime::DispatchRecord {
                id: "d-main".into(),
                repo: repo.clone(),
                branch: "main".into(),
                base_ref: None,
                worktree: repo.clone(),
                backend: Backend::Codex,
                brief: "main".into(),
                from_bot: None,
                model: None,
                effort: None,
                permissions: None,
                fallback_backends: Vec::new(),
                session_id: "s-1".into(),
                status: winc_ade_runtime::DispatchStatus::Completed,
                summary: None,
                error_code: None,
                retry_at: None,
                requested_backend: None,
                fallback_reason: None,
                created_at: 100,
                updated_at: 200,
            },
            winc_ade_runtime::DispatchRecord {
                id: "d-wt".into(),
                repo: repo.clone(),
                branch: "task-1".into(),
                base_ref: None,
                worktree: wt.clone(),
                backend: Backend::Codex,
                brief: "wt".into(),
                from_bot: Some("bot-1".into()),
                model: None,
                effort: None,
                permissions: None,
                fallback_backends: Vec::new(),
                session_id: "s-2".into(),
                status: winc_ade_runtime::DispatchStatus::Completed,
                summary: None,
                error_code: None,
                retry_at: None,
                requested_backend: None,
                fallback_reason: None,
                created_at: 100,
                updated_at: 200,
            },
        ];
        let map = compute_temp_worktrees(&dispatches);
        assert_eq!(map.len(), 1);
        assert_eq!(map[&wt].repo, repo);
        assert_eq!(map[&wt].from_bot.as_deref(), Some("bot-1"));
        let mut records = dispatches.clone();
        for (updated_at, from_bot) in [
            (500, Some("  ")),
            (400, None),
            (300, Some(" bot-new ")),
            (250, Some("bot-old")),
        ] {
            let mut record = dispatches[1].clone();
            record.updated_at = updated_at;
            record.from_bot = from_bot.map(str::to_owned);
            records.push(record);
        }
        assert_eq!(
            compute_temp_worktrees(&records)[&wt].from_bot.as_deref(),
            Some("bot-new")
        );
        records.reverse();
        assert_eq!(
            compute_temp_worktrees(&records)[&wt].from_bot.as_deref(),
            Some("bot-new")
        );
        records.iter_mut().for_each(|d| d.from_bot = None);
        assert_eq!(compute_temp_worktrees(&records)[&wt].from_bot, None);
        records
            .iter_mut()
            .for_each(|d| d.from_bot = Some(" ".into()));
        assert_eq!(compute_temp_worktrees(&records)[&wt].from_bot, None);
        records[0].worktree = PathBuf::new();
        assert!(!compute_temp_worktrees(&records).contains_key(&PathBuf::new()));
    }

    #[test]
    fn evaluate_temp_worktree_actions_hides_at_5m_and_deletes_at_24h() {
        let repo = PathBuf::from("/repo");
        let wt = PathBuf::from("/repo.worktrees/temp-task");
        let mut dispatches = vec![winc_ade_runtime::DispatchRecord {
            id: "d-1".into(),
            repo: repo.clone(),
            branch: "temp-task".into(),
            base_ref: None,
            worktree: wt.clone(),
            backend: Backend::Codex,
            brief: "do task".into(),
            from_bot: Some("bot-1".into()),
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: Vec::new(),
            session_id: "s-1".into(),
            status: winc_ade_runtime::DispatchStatus::Completed,
            summary: None,
            error_code: None,
            retry_at: None,
            requested_backend: None,
            fallback_reason: None,
            created_at: 1_000,
            updated_at: 1_000,
        }];
        let temp_map = compute_temp_worktrees(&dispatches);
        let visible = BTreeMap::from([(repo.clone(), vec![repo.clone(), wt.clone()])]);
        let empty_sessions = Vec::new();
        let empty_live = Vec::new();
        let empty_ts = BTreeMap::new();

        // Under 5 minutes -> no action.
        assert!(
            evaluate_temp_worktree_actions(
                &temp_map,
                &dispatches,
                &empty_sessions,
                &empty_live,
                &visible,
                &empty_ts,
                &empty_ts,
                None,
                1_000 + TEMP_WT_HIDE_SECS - 1,
            )
            .is_empty()
        );

        // At 5 minutes -> Hide.
        assert_eq!(
            evaluate_temp_worktree_actions(
                &temp_map,
                &dispatches,
                &empty_sessions,
                &empty_live,
                &visible,
                &empty_ts,
                &empty_ts,
                None,
                1_000 + TEMP_WT_HIDE_SECS,
            ),
            vec![TempWorktreeAction::Hide {
                repo: repo.clone(),
                worktree: wt.clone(),
            }]
        );

        // If user is currently viewing it -> no action.
        assert!(
            evaluate_temp_worktree_actions(
                &temp_map,
                &dispatches,
                &empty_sessions,
                &empty_live,
                &visible,
                &empty_ts,
                &empty_ts,
                Some(wt.as_path()),
                1_000 + TEMP_WT_DELETE_SECS,
            )
            .is_empty()
        );

        // User interacted recently -> resets the 5m timer.
        let recent_interaction = BTreeMap::from([(wt.clone(), 1_000 + TEMP_WT_HIDE_SECS)]);
        assert!(
            evaluate_temp_worktree_actions(
                &temp_map,
                &dispatches,
                &empty_sessions,
                &empty_live,
                &visible,
                &recent_interaction,
                &empty_ts,
                None,
                1_000 + TEMP_WT_HIDE_SECS + 60,
            )
            .is_empty()
        );

        // Already hidden at 5m -> no redundant Hide.
        let hidden_visible = BTreeMap::from([(repo.clone(), vec![repo.clone()])]);
        assert!(
            evaluate_temp_worktree_actions(
                &temp_map,
                &dispatches,
                &empty_sessions,
                &empty_live,
                &hidden_visible,
                &empty_ts,
                &empty_ts,
                None,
                1_000 + TEMP_WT_HIDE_SECS + 10,
            )
            .is_empty()
        );

        // At 24 hours -> Delete even when already hidden.
        assert_eq!(
            evaluate_temp_worktree_actions(
                &temp_map,
                &dispatches,
                &empty_sessions,
                &empty_live,
                &hidden_visible,
                &empty_ts,
                &empty_ts,
                None,
                1_000 + TEMP_WT_DELETE_SECS,
            ),
            vec![TempWorktreeAction::Delete {
                repo: repo.clone(),
                worktree: wt.clone(),
            }]
        );

        // Retry cooldown skips duplicate Delete.
        let attempted = BTreeMap::from([(wt.clone(), 1_000 + TEMP_WT_DELETE_SECS)]);
        assert!(
            evaluate_temp_worktree_actions(
                &temp_map,
                &dispatches,
                &empty_sessions,
                &empty_live,
                &hidden_visible,
                &empty_ts,
                &attempted,
                None,
                1_000 + TEMP_WT_DELETE_SECS + 60,
            )
            .is_empty()
        );

        // Active dispatch never hides or deletes.
        dispatches[0].status = winc_ade_runtime::DispatchStatus::Running;
        assert!(
            evaluate_temp_worktree_actions(
                &temp_map,
                &dispatches,
                &empty_sessions,
                &empty_live,
                &visible,
                &empty_ts,
                &empty_ts,
                None,
                1_000 + TEMP_WT_DELETE_SECS * 2,
            )
            .is_empty()
        );
    }

    #[test]
    fn external_editor_layout_occupies_full_main_workspace_without_agent_or_tools() {
        let bounds = Rect::new(0.0, 0.0, 1440.0, 900.0);
        let layout = AdeLayout::compute_with_mode(
            bounds,
            true,
            RightPaneMode::ExternalEditor,
            None,
            Some(0.22),
        );
        assert!(!layout.main_visible);
        assert!(layout.diff.is_none());
        assert!(layout.diff_divider.is_none());
        let editor = layout
            .review
            .expect("external editor should occupy main workspace");
        assert!((editor.x - (layout.nav.right() + winc_theme::ISLAND_GAP)).abs() < 0.5);
        assert!((editor.right() - (bounds.right() - winc_theme::ISLAND_MARGIN)).abs() < 0.5);
    }

    #[test]
    fn external_workspace_adds_dedups_syncs_and_exits_cleanly() {
        let mut shell = sync_test_shell();
        let file_a = PathBuf::from("C:/temp/notes.md");
        let file_b = PathBuf::from("C:/temp/script.py");

        with_test_context(|ctx| {
            shell.on_external_files_opened(ctx, &[file_a.clone(), file_b.clone(), file_a.clone()]);
            assert_eq!(shell.right_mode, RightPaneMode::ExternalEditor);
            assert!(shell.last_agent_rect.is_none());
            assert!(shell.last_tools_rect.is_none());
            assert!(shell.last_editor_rect.is_some());
            assert_eq!(ctx.actions.agent_action, Some(ShellAgentAction::Blur));
            let ws = shell
                .external_workspace
                .as_ref()
                .expect("temp workspace created");
            assert_eq!(ws.files, vec![file_a.clone(), file_b.clone()]);
            assert_eq!(ws.active_file.as_ref(), Some(&file_a));
        });

        // 模拟宿主关闭一个外部标签后同步列表。
        with_test_context(|ctx| {
            shell.on_external_files_synced(ctx, std::slice::from_ref(&file_b));
            let ws = shell.external_workspace.as_ref().expect("still has file_b");
            assert_eq!(ws.files, vec![file_b.clone()]);
            assert_eq!(ws.active_file.as_ref(), Some(&file_b));
        });

        // 顶部返回按钮退出纯编辑器模式但保留临时项目以便再切回。
        with_test_context(|ctx| {
            shell.handle_hit(HitTarget::ToggleEditorMode, ctx);
            assert_eq!(shell.right_mode, RightPaneMode::Tools);
            assert!(shell.external_workspace.is_some());
            assert_eq!(
                ctx.actions.external_action,
                Some(ShellExternalAction::Leave { discard: false })
            );
        });

        // 再次点击左栏临时项目回到纯编辑器模式。
        with_test_context(|ctx| {
            shell.handle_hit(HitTarget::SelectExternalWorkspace, ctx);
            assert_eq!(shell.right_mode, RightPaneMode::ExternalEditor);
            assert_eq!(
                ctx.actions.external_action,
                Some(ShellExternalAction::Activate)
            );
        });

        // 最后一个标签关闭后自动清空临时项目并退出。
        with_test_context(|ctx| {
            shell.on_external_files_synced(ctx, &[]);
            shell.on_review_empty(ctx);
            assert!(shell.external_workspace.is_none());
            assert_eq!(shell.right_mode, RightPaneMode::Tools);
            assert_eq!(
                ctx.actions.external_action,
                Some(ShellExternalAction::Leave { discard: true })
            );
        });
    }

    #[test]
    fn external_launch_on_resumed_skips_auto_mounting_agent_until_exit() {
        let project = PathBuf::from("G:/code/sample-repo");
        let file = PathBuf::from("C:/temp/readme.md");
        let mut shell = sync_test_shell();
        shell.selected_project = Some(project.clone());
        shell.selected_worktree = Some(project.clone());

        with_test_context(|ctx| {
            shell.on_external_files_opened(ctx, std::slice::from_ref(&file));
        });
        with_test_context(|ctx| {
            shell.on_resumed(ctx);
            assert_eq!(shell.right_mode, RightPaneMode::ExternalEditor);
            assert!(shell.pending_worktree_mount);
            assert!(ctx.actions.agent_action.is_none());
        });

        // 退出纯编辑器模式后补挂载原工作树。
        with_test_context(|ctx| {
            shell.handle_hit(HitTarget::ToggleEditorMode, ctx);
            assert_eq!(shell.right_mode, RightPaneMode::Tools);
            assert!(!shell.pending_worktree_mount);
            assert!(matches!(
                &ctx.actions.agent_action,
                Some(ShellAgentAction::OpenWorktree { path, .. }) if *path == project
            ));
        });
    }

    #[test]
    fn selecting_worktree_exits_external_editor_mode_while_preserving_temp_workspace() {
        let project = PathBuf::from("G:/code/sample-repo");
        let file = PathBuf::from("C:/temp/scratch.txt");
        let mut shell = sync_test_shell();
        shell
            .snapshot
            .projects
            .push(winc_ade_runtime::ProjectRecord {
                root: project.clone(),
                name: "sample-repo".to_owned(),
                last_opened_at: 0,
                color: None,
                backend: None,
            });
        with_test_context(|ctx| {
            shell.on_external_files_opened(ctx, std::slice::from_ref(&file));
            assert_eq!(shell.right_mode, RightPaneMode::ExternalEditor);
        });
        with_test_context(|ctx| {
            shell.handle_hit(
                HitTarget::SelectWorktree(project.clone(), project.clone()),
                ctx,
            );
            assert_eq!(shell.right_mode, RightPaneMode::Tools);
            assert!(shell.external_workspace.is_some());
            assert!(matches!(
                &ctx.actions.agent_action,
                Some(ShellAgentAction::OpenWorktree { path, .. }) if *path == project
            ));
        });
    }

    #[test]
    fn build_connected_quotas_preserves_codex_probe_error_when_host_windows_empty() {
        let mut shell = sync_test_shell();
        shell.codex_quota_cache = Some(AgentQuotaSnapshot {
            backend: Backend::Codex,
            tier: None,
            buckets: Vec::new(),
            updated_at: 100,
            error: Some("failed to fetch codex rate limits".to_owned()),
        });
        let sessions = [ShellAgentSession {
            bot_id: None,
            dispatch_id: None,
            worktree: PathBuf::from("/tmp/repo"),
            backend_key: "codex",
            id: "s1".to_owned(),
            title: "t".to_owned(),
            active: true,
            selected_in_worktree: true,
            running: false,
            waiting: false,
            failed: false,
            error_code: None,
            retry_at: None,
            completed_at: None,
            order: 1,
        }];
        let host_quotas = [winc_app::shell::ShellAgentQuota {
            backend_key: "codex",
            tier: None,
            windows: Vec::new(),
        }];
        let out = shell.build_connected_quotas(
            &sessions,
            &host_quotas,
            [
                Backend::Codex,
                Backend::Antigravity,
                Backend::Claude,
                Backend::OpenCode,
            ],
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].backend, Backend::Codex);
        assert_eq!(
            out[0].error.as_deref(),
            Some("failed to fetch codex rate limits")
        );
    }
}
