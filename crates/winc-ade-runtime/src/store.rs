//! 基于 `winc-config::Json` 的 `krabo-state.json` 原子持久化与旧版 `winc/ade-*` 平滑迁移实现。
//!
//! 零新依赖复用工作区已有 JSON 读写能力，文件默认存放在 [`krabo_state_dir`]
//! （macOS: `~/Library/Application Support/krabo/krabo-state.json`；便携版与经典 `winc` 目录隔离）。

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::schedule::ScheduleRunState;
use winc_config::Json;

use crate::types::{
    BotItemKind, BotItemRecord, BotItemStatus, BotItemVerdict, BotRecord, BotSessionRecord,
    DispatchRecord, DispatchStatus, InboxItem, InboxKind, InboxState, ProjectRecord, SavedAgentTab,
    SessionRecord, SessionStatus, UiPreferences, backend_from_key,
};

/// 当前 `krabo-state.json` 格式版本号。
pub const STATE_SCHEMA_VERSION: u32 = 1;

/// Krabo 主状态文件名。
pub const KRABO_STATE_FILE: &str = "krabo-state.json";
/// 旧版 Winc ADE 主状态文件名（用于平滑迁移）。
pub const LEGACY_STATE_FILE: &str = "ade-state.json";
/// Krabo Bot 根目录名。
pub const KRABO_BOTS_DIR: &str = "bots";
/// 旧版 Winc ADE Bot 根目录名（用于平滑迁移）。
pub const LEGACY_BOTS_DIR: &str = "ade-bots";
/// Krabo 导航树偏好文件名。
pub const KRABO_NAV_TREE_FILE: &str = "nav-tree.json";
/// 旧版 Winc ADE 导航树偏好文件名（用于平滑迁移）。
pub const LEGACY_NAV_TREE_FILE: &str = "ade-nav-tree.json";
/// Krabo 交付提案账本文件名。
pub const KRABO_DELIVERY_FILE: &str = "delivery.json";
/// 旧版 Winc ADE 交付提案账本文件名（用于平滑迁移）。
pub const LEGACY_DELIVERY_FILE: &str = "ade-delivery.json";
/// Krabo 本地 IPC 发现文件名。
pub const KRABO_DISCOVERY_FILE: &str = "krabo-ipc.json";
/// 旧版 Winc ADE 本地 IPC 发现文件名（仅作 CLI 兼容回退）。
pub const LEGACY_DISCOVERY_FILE: &str = "winc-aded.json";

/// 临时文件序号，保证同进程多次并发保存不冲突。
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 需要落盘的 ADE 运行时状态。
#[derive(Debug, Clone, PartialEq)]
pub struct PersistedState {
    /// 本机计划执行态，不随 Bot 计划定义共享。
    /// Independent schedule execution history.
    pub schedule_history: Vec<crate::schedule::ScheduleRunRecord>,
    /// Machine-local schedule cursors, separate from shared Bot definitions.
    pub schedule_runs: BTreeMap<String, ScheduleRunState>,
    /// schema 版本号。
    pub version: u32,
    /// 已登记项目。
    pub projects: Vec<ProjectRecord>,
    /// 每个项目在侧栏设为可见的工作树列表。
    pub visible_worktrees: BTreeMap<PathBuf, Vec<PathBuf>>,
    /// 界面分栏宽度、显隐与上次选中项目/工作树偏好。
    pub ui: UiPreferences,
    /// 已打开的原生 `winc-agent` 会话标签快照（关联真实客户端 session ID）。
    pub agent_tabs: Vec<SavedAgentTab>,
    /// 已创建的本地 Bot 列表（默认为空）。
    pub bots: Vec<BotRecord>,
    /// 已发起的派工记录列表（最新在前）。
    pub dispatches: Vec<DispatchRecord>,
    /// Bot Item 任务单列表（最新在前）。
    pub items: Vec<BotItemRecord>,
    /// 已记录会话（重启后活跃连接状态统一复位为 [`SessionStatus::Idle`]）。
    pub sessions: Vec<SessionRecord>,
    /// 当前激活会话 ID。
    pub active_session: Option<String>,
    /// 持久化收件箱条目。
    pub inbox: Vec<InboxItem>,
}

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            version: STATE_SCHEMA_VERSION,
            schedule_runs: BTreeMap::new(),
            schedule_history: Vec::new(),
            projects: Vec::new(),
            visible_worktrees: BTreeMap::new(),
            ui: UiPreferences::default(),
            agent_tabs: Vec::new(),
            bots: Vec::new(),
            dispatches: Vec::new(),
            items: Vec::new(),
            sessions: Vec::new(),
            active_session: None,
            inbox: Vec::new(),
        }
    }
}

/// 返回旧版 Winc ADE 状态目录（即经典 `winc` 状态文件所在目录）。
#[must_use]
pub fn legacy_state_dir() -> Option<PathBuf> {
    let classic = winc_config::state_path()?;
    classic.parent().map(Path::to_path_buf)
}

/// 返回 Krabo 状态根目录。
///
/// 标准安装下与经典 `winc` 目录同级（例如 macOS 的 `~/Library/Application Support/krabo`）；
/// 便携版（父目录不是 `winc`）保持在原便携数据目录内，保证便携包自包含。
#[must_use]
pub fn krabo_state_dir() -> Option<PathBuf> {
    let legacy = legacy_state_dir()?;
    let is_winc_dir = legacy
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("winc"));
    if is_winc_dir {
        legacy.parent().map(|p| p.join("krabo"))
    } else {
        Some(legacy)
    }
}

/// 返回默认的 Krabo 状态文件路径（`krabo-state.json`）。
#[must_use]
pub fn ade_state_path() -> Option<PathBuf> {
    Some(krabo_state_dir()?.join(KRABO_STATE_FILE))
}

/// 返回默认的 Krabo 交付提案账本路径（`delivery.json`）。
#[must_use]
pub fn delivery_path() -> Option<PathBuf> {
    Some(krabo_state_dir()?.join(KRABO_DELIVERY_FILE))
}

/// 执行一次非破坏性、幂等的旧版数据迁移（从 `winc/ade-*` 复制到 `krabo/*`）。
///
/// 仅在旧文件/目录存在且新位置不存在时复制，不覆盖新数据，也不删除旧目录以保留回滚余地。
///
/// # Errors
///
/// 当创建目录、复制文件或原子替换失败时返回 I/O 错误。
pub fn migrate_legacy_data() -> std::io::Result<()> {
    let (Some(legacy_dir), Some(krabo_dir)) = (legacy_state_dir(), krabo_state_dir()) else {
        return Ok(());
    };
    migrate_legacy_data_in(&legacy_dir, &krabo_dir)
}

/// 在指定 `legacy_dir` 与 `krabo_dir` 之间执行非破坏性、幂等的旧版数据迁移。
///
/// # Errors
///
/// 当创建目录、复制文件或原子替换失败时返回 I/O 错误。
pub fn migrate_legacy_data_in(legacy_dir: &Path, krabo_dir: &Path) -> std::io::Result<()> {
    if !legacy_dir.is_dir() {
        return Ok(());
    }
    let file_pairs = [
        (LEGACY_STATE_FILE, KRABO_STATE_FILE),
        (LEGACY_NAV_TREE_FILE, KRABO_NAV_TREE_FILE),
        (LEGACY_DELIVERY_FILE, KRABO_DELIVERY_FILE),
    ];
    let legacy_bots = legacy_dir.join(LEGACY_BOTS_DIR);
    let target_bots = krabo_dir.join(KRABO_BOTS_DIR);
    let need_bots = legacy_bots.is_dir() && !target_bots.exists();
    let need_any_file = file_pairs
        .iter()
        .any(|(old, new)| legacy_dir.join(old).is_file() && !krabo_dir.join(new).exists());
    if !need_bots && !need_any_file {
        return Ok(());
    }
    fs::create_dir_all(krabo_dir)?;
    for (old_name, new_name) in file_pairs {
        let src = legacy_dir.join(old_name);
        let dst = krabo_dir.join(new_name);
        if src.is_file() && !dst.exists() {
            copy_file_atomic(&src, &dst)?;
        }
    }
    if need_bots {
        let staging = krabo_dir.join(format!(".{KRABO_BOTS_DIR}.migrating"));
        if staging.exists() {
            let _ = fs::remove_dir_all(&staging);
        }
        if let Err(err) = copy_dir_recursive(&legacy_bots, &staging, &legacy_bots, &target_bots) {
            let _ = fs::remove_dir_all(&staging);
            return Err(err);
        }
        fs::rename(&staging, &target_bots)?;
    }
    Ok(())
}

fn copy_file_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = dst
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    let tmp = dst.with_file_name(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));
    let bytes = fs::read(src)?;
    let write_res = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        if let Ok(meta) = fs::metadata(src) {
            let _ = fs::set_permissions(&tmp, meta.permissions());
        }
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn copy_dir_recursive(
    src: &Path,
    dst: &Path,
    old_root: &Path,
    new_root: &Path,
) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    if let Ok(meta) = fs::symlink_metadata(src) {
        let _ = fs::set_permissions(dst, meta.permissions());
    }
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            let link_target = fs::read_link(&src_path)?;
            let rewritten = match link_target.strip_prefix(old_root) {
                Ok(rel) => new_root.join(rel),
                Err(_) => link_target,
            };
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&rewritten, &dst_path)?;
            }
            #[cfg(windows)]
            {
                if src_path.is_dir() {
                    let _ = std::os::windows::fs::symlink_dir(&rewritten, &dst_path);
                } else {
                    let _ = std::os::windows::fs::symlink_file(&rewritten, &dst_path);
                }
            }
        } else if file_type.is_dir() {
            copy_dir_recursive(&src_path, &dst_path, old_root, new_root)?;
        } else if file_type.is_file() {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

/// 将 [`PersistedState`] 编码为 [`Json`]。
#[must_use]
pub fn encode_state(state: &PersistedState) -> Json {
    let projects = state
        .projects
        .iter()
        .map(|p| {
            let mut items = vec![
                ("root", Json::String(p.root.to_string_lossy().into_owned())),
                ("name", Json::String(p.name.clone())),
                ("lastOpenedAt", Json::Number(p.last_opened_at as f64)),
            ];
            if let Some(color) = p.color {
                items.push(("color", Json::Number(f64::from(color))));
            }
            if let Some(backend) = p.backend {
                items.push(("backend", Json::String(backend.key().to_owned())));
            }
            Json::object(items)
        })
        .collect();

    let sessions = state
        .sessions
        .iter()
        .map(|s| {
            let mut items = vec![
                ("id", Json::String(s.id.clone())),
                ("backend", Json::String(s.backend.key().to_owned())),
                (
                    "projectRoot",
                    Json::String(s.project_root.to_string_lossy().into_owned()),
                ),
                (
                    "worktreePath",
                    Json::String(s.worktree_path.to_string_lossy().into_owned()),
                ),
                ("title", Json::String(s.title.clone())),
                ("status", Json::String(s.status.as_key().to_owned())),
                ("updatedAt", Json::Number(s.updated_at as f64)),
            ];
            if let Some(id) = &s.provider_session_id {
                items.push(("providerSessionId", Json::String(id.clone())));
            }
            if let Some(err) = &s.last_error {
                items.push(("lastError", Json::String(err.clone())));
            }
            Json::object(items)
        })
        .collect();

    let inbox = state
        .inbox
        .iter()
        .map(|i| {
            let mut items = vec![
                ("id", Json::String(i.id.clone())),
                ("kind", Json::String(i.kind.as_key().to_owned())),
                ("sessionId", Json::String(i.session_id.clone())),
                ("title", Json::String(i.title.clone())),
                ("summary", Json::String(i.summary.clone())),
                ("state", Json::String(i.state.as_key().to_owned())),
                ("createdAt", Json::Number(i.created_at as f64)),
            ];
            if let Some(req) = i.request_id {
                items.push(("requestId", Json::Number(req as f64)));
            }
            Json::object(items)
        })
        .collect();

    let visible_wt = state.visible_worktrees.iter().map(|(repo, list)| {
        (
            repo.to_string_lossy().into_owned(),
            Json::Array(
                list.iter()
                    .map(|p| Json::String(p.to_string_lossy().into_owned()))
                    .collect(),
            ),
        )
    });
    let mut ui_items = vec![
        ("diffOpen", Json::Bool(state.ui.diff_open)),
        ("ipcEnabled", Json::Bool(state.ui.ipc_enabled)),
        ("maintenance", Json::String(state.ui.maintenance.encode())),
        ("botsAutoSync", Json::Bool(state.ui.bots_auto_sync)),
    ];
    if let Some(url) = &state.ui.bots_repo_url {
        ui_items.push(("botsRepoUrl", Json::String(url.clone())));
    }
    if let Some(p) = &state.ui.bots_root {
        ui_items.push(("botsRoot", Json::String(p.to_string_lossy().into_owned())));
    }
    if let Some(p) = &state.ui.selected_project {
        ui_items.push((
            "selectedProject",
            Json::String(p.to_string_lossy().into_owned()),
        ));
    }
    if let Some(w) = &state.ui.selected_worktree {
        ui_items.push((
            "selectedWorktree",
            Json::String(w.to_string_lossy().into_owned()),
        ));
    }
    if let Some(nr) = state.ui.nav_ratio {
        ui_items.push(("navRatio", Json::Number(f64::from(nr))));
    }
    if let Some(rr) = state.ui.right_ratio {
        ui_items.push(("rightRatio", Json::Number(f64::from(rr))));
    }

    let agent_tabs: Vec<Json> = state
        .agent_tabs
        .iter()
        .map(|t| {
            Json::object(vec![
                (
                    "worktree",
                    Json::String(t.worktree.to_string_lossy().into_owned()),
                ),
                ("backend", Json::String(t.backend.key().to_owned())),
                ("botId", t.bot_id.clone().map_or(Json::Null, Json::String)),
                ("sessionId", Json::String(t.session_id.clone())),
                ("title", Json::String(t.title.clone())),
                ("active", Json::Bool(t.active)),
                ("order", Json::Number(t.order as f64)),
            ])
        })
        .collect();

    let bots: Vec<Json> = state
        .bots
        .iter()
        .map(|b| {
            let bs: Vec<Json> = b
                .sessions
                .iter()
                .map(|s| {
                    Json::object(vec![
                        ("id", Json::String(s.id.clone())),
                        ("title", Json::String(s.title.clone())),
                        ("updatedAt", Json::Number(s.updated_at as f64)),
                    ])
                })
                .collect();
            let mut items = vec![
                ("id", Json::String(b.id.clone())),
                ("name", Json::String(b.name.clone())),
                ("backend", Json::String(b.backend.key().to_owned())),
                ("systemPrompt", Json::String(b.system_prompt.clone())),
                ("memoryEnabled", Json::Bool(b.memory_enabled)),
                ("sessions", Json::Array(bs)),
                ("createdAt", Json::Number(b.created_at as f64)),
            ];
            if let Some(avatar) = b.avatar.as_deref().filter(|s| !s.is_empty()) {
                items.push(("avatar", Json::String(avatar.to_owned())));
            }
            if let Some(color) = b.color {
                items.push(("color", Json::Number(f64::from(color))));
            }
            if let Some(dir) = &b.workspace_dir {
                items.push((
                    "workspaceDir",
                    Json::String(dir.to_string_lossy().into_owned()),
                ));
            }
            Json::object(items)
        })
        .collect();

    let dispatches: Vec<Json> = state
        .dispatches
        .iter()
        .map(|d| {
            let mut items = vec![
                ("id", Json::String(d.id.clone())),
                ("repo", Json::String(d.repo.to_string_lossy().into_owned())),
                ("branch", Json::String(d.branch.clone())),
                (
                    "worktree",
                    Json::String(d.worktree.to_string_lossy().into_owned()),
                ),
                ("backend", Json::String(d.backend.key().to_owned())),
                ("brief", Json::String(d.brief.clone())),
                ("sessionId", Json::String(d.session_id.clone())),
                ("status", Json::String(d.status.as_str().to_owned())),
                ("createdAt", Json::Number(d.created_at as f64)),
                ("updatedAt", Json::Number(d.updated_at as f64)),
            ];
            if let Some(base_ref) = &d.base_ref {
                items.push(("baseRef", Json::String(base_ref.clone())));
            }
            if let Some(bot) = &d.from_bot {
                items.push(("fromBot", Json::String(bot.clone())));
            }
            if let Some(model) = &d.model {
                items.push(("model", Json::String(model.clone())));
            }
            if let Some(effort) = &d.effort {
                items.push(("effort", Json::String(effort.clone())));
            }
            if let Some(permissions) = &d.permissions {
                items.push(("permissions", Json::String(permissions.clone())));
            }
            if !d.fallback_backends.is_empty() {
                items.push((
                    "fallbackBackends",
                    Json::Array(
                        d.fallback_backends
                            .iter()
                            .map(|b| Json::String(b.key().to_owned()))
                            .collect(),
                    ),
                ));
            }
            if let Some(summary) = &d.summary {
                items.push(("summary", Json::String(summary.clone())));
            }
            if let Some(code) = &d.error_code {
                items.push(("errorCode", Json::String(code.clone())));
            }
            if let Some(retry_at) = &d.retry_at {
                items.push(("retryAt", Json::String(retry_at.clone())));
            }
            if let Some(req_b) = d.requested_backend {
                items.push(("requestedBackend", Json::String(req_b.key().to_owned())));
            }
            if let Some(reason) = &d.fallback_reason {
                items.push(("fallbackReason", Json::String(reason.clone())));
            }
            Json::object(items)
        })
        .collect();

    let items: Vec<Json> = state
        .items
        .iter()
        .map(|it| {
            let mut fields = vec![
                ("id", Json::String(it.id.clone())),
                ("fromBot", Json::String(it.from_bot.clone())),
                ("toBot", Json::String(it.to_bot.clone())),
                ("kind", Json::String(it.kind.as_key().to_owned())),
                ("status", Json::String(it.status.as_key().to_owned())),
                ("title", Json::String(it.title.clone())),
                ("note", Json::String(it.note.clone())),
                ("version", Json::Number(it.version as f64)),
                ("createdAt", Json::Number(it.created_at as f64)),
                ("updatedAt", Json::Number(it.updated_at as f64)),
            ];
            if let Some(wt) = &it.worktree {
                fields.push(("worktree", Json::String(wt.to_string_lossy().into_owned())));
            }
            if let Some(br) = &it.branch {
                fields.push(("branch", Json::String(br.clone())));
            }
            if let Some(verdict) = it.verdict {
                fields.push(("verdict", Json::String(verdict.as_key().to_owned())));
            }
            Json::object(fields)
        })
        .collect();

    let mut root = vec![
        (
            "scheduleHistory",
            Json::Array(
                state
                    .schedule_history
                    .iter()
                    .map(encode_schedule_run)
                    .collect(),
            ),
        ),
        (
            "scheduleRuns",
            Json::Object(
                state
                    .schedule_runs
                    .iter()
                    .map(|(key, run)| {
                        let mut fields = Vec::new();
                        if let Some(at) = run.last_run_at {
                            fields.push(("lastRunAt", schedule_timestamp(at)));
                        }
                        if let Some(status) = &run.last_status {
                            fields.push(("lastStatus", Json::String(status.clone())));
                        }
                        if let Some(at) = run.next_run_at {
                            fields.push(("nextRunAt", schedule_timestamp(at)));
                        }
                        (key.clone(), Json::object(fields))
                    })
                    .collect(),
            ),
        ),
        ("version", Json::Number(f64::from(state.version))),
        ("projects", Json::Array(projects)),
        ("visibleWorktrees", Json::object(visible_wt)),
        ("ui", Json::object(ui_items)),
        ("agentTabs", Json::Array(agent_tabs)),
        ("bots", Json::Array(bots)),
        ("dispatches", Json::Array(dispatches)),
        ("items", Json::Array(items)),
        ("sessions", Json::Array(sessions)),
        ("inbox", Json::Array(inbox)),
    ];
    if let Some(active) = &state.active_session {
        root.push(("activeSession", Json::String(active.clone())));
    }
    Json::object(root)
}

/// 从 [`Json`] 解析 [`PersistedState`]。
///
/// # Errors
///
/// 当顶层不是对象或 JSON 结构损坏时返回错误说明。
pub fn decode_state(json: &Json) -> Result<PersistedState, String> {
    if json.as_object().is_none() {
        return Err("ade-state.json 顶层必须为 JSON 对象".to_owned());
    }
    let version = json
        .get("version")
        .and_then(Json::as_number)
        .map_or(STATE_SCHEMA_VERSION, |n| n as u32);

    let projects = json
        .get("projects")
        .and_then(Json::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let root = PathBuf::from(item.get("root")?.as_str()?);
                    let name = item
                        .get("name")
                        .and_then(Json::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| default_name(&root));
                    let last_opened_at = item
                        .get("lastOpenedAt")
                        .and_then(Json::as_number)
                        .map_or(0, |n| n.max(0.0) as u64);
                    let color = item
                        .get("color")
                        .and_then(Json::as_number)
                        .filter(|n| n.is_finite() && *n >= 0.0)
                        .map(|n| (n.round() as u32).min(u8::MAX as u32) as u8);
                    let backend = item
                        .get("backend")
                        .and_then(Json::as_str)
                        .map(backend_from_key);
                    Some(ProjectRecord {
                        root,
                        name,
                        last_opened_at,
                        color,
                        backend,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let sessions = json
        .get("sessions")
        .and_then(Json::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let id = item.get("id")?.as_str()?.to_owned();
                    let backend = item
                        .get("backend")
                        .and_then(Json::as_str)
                        .map_or_else(|| backend_from_key("codex"), backend_from_key);
                    let project_root = PathBuf::from(item.get("projectRoot")?.as_str()?);
                    let worktree_path = item
                        .get("worktreePath")
                        .and_then(Json::as_str)
                        .map_or_else(|| project_root.clone(), PathBuf::from);
                    let title = item
                        .get("title")
                        .and_then(Json::as_str)
                        .unwrap_or("Session")
                        .to_owned();
                    let provider_session_id = item
                        .get("providerSessionId")
                        .and_then(Json::as_str)
                        .map(str::to_owned);
                    let last_error = item
                        .get("lastError")
                        .and_then(Json::as_str)
                        .map(str::to_owned);
                    let updated_at = item
                        .get("updatedAt")
                        .and_then(Json::as_number)
                        .map_or(0, |n| n.max(0.0) as u64);
                    let status = item
                        .get("status")
                        .and_then(Json::as_str)
                        .map(SessionStatus::from_key)
                        .map_or(SessionStatus::Idle, |s| match s {
                            // 进程重启后不存在活跃连接，统一复位为 Idle。
                            SessionStatus::Starting
                            | SessionStatus::Ready
                            | SessionStatus::Running
                            | SessionStatus::WaitingInput => SessionStatus::Idle,
                            other => other,
                        });
                    Some(SessionRecord {
                        id,
                        backend,
                        provider_session_id,
                        project_root,
                        worktree_path,
                        title,
                        status,
                        active_turn: None,
                        last_turn_status: None,
                        last_error,
                        pending_approvals: Vec::new(),
                        pending_elicitations: Vec::new(),
                        updated_at,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let inbox = json
        .get("inbox")
        .and_then(Json::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let id = item.get("id")?.as_str()?.to_owned();
                    let kind = InboxKind::from_key(item.get("kind")?.as_str()?)?;
                    let session_id = item.get("sessionId")?.as_str()?.to_owned();
                    let title = item
                        .get("title")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let summary = item
                        .get("summary")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let request_id = item
                        .get("requestId")
                        .and_then(Json::as_number)
                        .map(|n| n.max(0.0) as u64);
                    let state = item
                        .get("state")
                        .and_then(Json::as_str)
                        .map_or(InboxState::Unread, InboxState::from_key);
                    let created_at = item
                        .get("createdAt")
                        .and_then(Json::as_number)
                        .map_or(0, |n| n.max(0.0) as u64);
                    Some(InboxItem {
                        id,
                        kind,
                        session_id,
                        title,
                        summary,
                        request_id,
                        state,
                        created_at,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let visible_worktrees = json
        .get("visibleWorktrees")
        .and_then(Json::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| {
                    let arr = v.as_array()?;
                    let paths = arr
                        .iter()
                        .filter_map(|item| item.as_str().map(PathBuf::from))
                        .collect();
                    Some((PathBuf::from(k), paths))
                })
                .collect()
        })
        .unwrap_or_default();

    let ui = json
        .get("ui")
        .and_then(|u| u.as_object().map(|_| u))
        .map(|u| UiPreferences {
            bots_repo_url: u
                .get("botsRepoUrl")
                .and_then(Json::as_str)
                .map(str::trim)
                .filter(|url| !url.is_empty())
                .map(str::to_owned),
            maintenance: crate::maintenance::Policy::decode(
                u.get("maintenance").and_then(Json::as_str).unwrap_or(""),
            ),
            bots_auto_sync: u
                .get("botsAutoSync")
                .and_then(Json::as_bool)
                .unwrap_or(true),
            bots_root: u.get("botsRoot").and_then(Json::as_str).map(PathBuf::from),
            selected_project: u
                .get("selectedProject")
                .and_then(Json::as_str)
                .map(PathBuf::from),
            selected_worktree: u
                .get("selectedWorktree")
                .and_then(Json::as_str)
                .map(PathBuf::from),
            nav_ratio: u
                .get("navRatio")
                .and_then(Json::as_number)
                .map(|n| n as f32)
                .filter(|r| r.is_finite() && *r > 0.0 && *r < 1.0),
            right_ratio: u
                .get("rightRatio")
                .and_then(Json::as_number)
                .map(|n| n as f32)
                .filter(|r| r.is_finite() && *r > 0.0 && *r < 1.0),
            diff_open: u.get("diffOpen").and_then(Json::as_bool).unwrap_or(true),
            ipc_enabled: u.get("ipcEnabled").and_then(Json::as_bool).unwrap_or(true),
        })
        .unwrap_or_default();

    let agent_tabs = json
        .get("agentTabs")
        .and_then(Json::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let worktree = item.get("worktree").and_then(Json::as_str)?;
                    let backend = item
                        .get("backend")
                        .and_then(Json::as_str)
                        .map(backend_from_key)
                        .unwrap_or(winc_agent::Backend::Codex);
                    let session_id = item.get("sessionId").and_then(Json::as_str)?;
                    if session_id.is_empty() || session_id.starts_with("__pending__:") {
                        return None;
                    }
                    let title = item
                        .get("title")
                        .and_then(Json::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let active = item.get("active").and_then(Json::as_bool).unwrap_or(false);
                    let order = item
                        .get("order")
                        .and_then(Json::as_number)
                        .map_or(0, |n| n.max(0.0) as u64);
                    Some(SavedAgentTab {
                        bot_id: item.get("botId").and_then(Json::as_str).map(str::to_owned),
                        worktree: PathBuf::from(worktree),
                        backend,
                        session_id: session_id.to_owned(),
                        title,
                        active,
                        order,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let bots = json
        .get("bots")
        .and_then(Json::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let id = item.get("id").and_then(Json::as_str)?;
                    let name = item.get("name").and_then(Json::as_str)?;
                    let backend = item
                        .get("backend")
                        .and_then(Json::as_str)
                        .map(backend_from_key)
                        .unwrap_or(winc_agent::Backend::Codex);
                    let workspace_dir = item
                        .get("workspaceDir")
                        .and_then(Json::as_str)
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from);
                    let system_prompt = item
                        .get("systemPrompt")
                        .and_then(Json::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let memory_enabled = item
                        .get("memoryEnabled")
                        .and_then(Json::as_bool)
                        .unwrap_or(true);
                    let created_at = item
                        .get("createdAt")
                        .and_then(Json::as_number)
                        .map_or(0, |n| n.max(0.0) as u64);
                    let sessions = item
                        .get("sessions")
                        .and_then(Json::as_array)
                        .map(|list| {
                            list.iter()
                                .filter_map(|s| {
                                    let sid = s.get("id").and_then(Json::as_str)?;
                                    let title = s
                                        .get("title")
                                        .and_then(Json::as_str)
                                        .unwrap_or_default()
                                        .to_owned();
                                    let updated_at = s
                                        .get("updatedAt")
                                        .and_then(Json::as_number)
                                        .map_or(0, |n| n.max(0.0) as u64);
                                    Some(BotSessionRecord {
                                        id: sid.to_owned(),
                                        title,
                                        updated_at,
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let avatar = item
                        .get("avatar")
                        .and_then(Json::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let color = item
                        .get("color")
                        .and_then(Json::as_number)
                        .filter(|n| n.is_finite() && *n >= 0.0)
                        .map(|n| (n.round() as u32).min(u8::MAX as u32) as u8);
                    Some(BotRecord {
                        id: id.to_owned(),
                        name: name.to_owned(),
                        avatar,
                        color,
                        backend,
                        workspace_dir,
                        system_prompt,
                        memory_enabled,
                        sessions,
                        created_at,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let dispatches = json
        .get("dispatches")
        .and_then(Json::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let id = item.get("id").and_then(Json::as_str)?.to_owned();
                    let repo = PathBuf::from(item.get("repo").and_then(Json::as_str)?);
                    let branch = item.get("branch").and_then(Json::as_str)?.to_owned();
                    let base_ref = item
                        .get("baseRef")
                        .and_then(Json::as_str)
                        .map(str::to_owned);
                    let worktree = PathBuf::from(item.get("worktree").and_then(Json::as_str)?);
                    let backend = backend_from_key(
                        item.get("backend")
                            .and_then(Json::as_str)
                            .unwrap_or("codex"),
                    );
                    let brief = item
                        .get("brief")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let from_bot = item
                        .get("fromBot")
                        .and_then(Json::as_str)
                        .map(str::to_owned);
                    let model = item.get("model").and_then(Json::as_str).map(str::to_owned);
                    let effort = item.get("effort").and_then(Json::as_str).map(str::to_owned);
                    let permissions = item
                        .get("permissions")
                        .and_then(Json::as_str)
                        .map(str::to_owned);
                    let fallback_backends = item
                        .get("fallbackBackends")
                        .and_then(Json::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Json::as_str)
                                .map(backend_from_key)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    let session_id = item
                        .get("sessionId")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let status = item
                        .get("status")
                        .and_then(Json::as_str)
                        .map_or(DispatchStatus::Queued, DispatchStatus::from_key);
                    let summary = item
                        .get("summary")
                        .and_then(Json::as_str)
                        .map(str::to_owned);
                    let error_code = item
                        .get("errorCode")
                        .and_then(Json::as_str)
                        .map(str::to_owned);
                    let retry_at = item
                        .get("retryAt")
                        .and_then(Json::as_str)
                        .map(str::to_owned);
                    let requested_backend = item
                        .get("requestedBackend")
                        .and_then(Json::as_str)
                        .map(backend_from_key);
                    let fallback_reason = item
                        .get("fallbackReason")
                        .and_then(Json::as_str)
                        .map(str::to_owned);
                    let created_at = match item.get("createdAt") {
                        Some(Json::Number(n)) if *n >= 0.0 => *n as u64,
                        _ => 0,
                    };
                    let updated_at = match item.get("updatedAt") {
                        Some(Json::Number(n)) if *n >= 0.0 => *n as u64,
                        _ => created_at,
                    };
                    Some(DispatchRecord {
                        id,
                        repo,
                        branch,
                        base_ref,
                        worktree,
                        backend,
                        brief,
                        from_bot,
                        model,
                        effort,
                        permissions,
                        fallback_backends,
                        session_id,
                        status,
                        summary,
                        error_code,
                        retry_at,
                        requested_backend,
                        fallback_reason,
                        created_at,
                        updated_at,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let items = json
        .get("items")
        .and_then(Json::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let id = item.get("id")?.as_str()?.to_owned();
                    let from_bot = item.get("fromBot")?.as_str()?.to_owned();
                    let to_bot = item.get("toBot")?.as_str()?.to_owned();
                    let worktree = item
                        .get("worktree")
                        .and_then(Json::as_str)
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from);
                    let branch = item
                        .get("branch")
                        .and_then(Json::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let kind = match item
                        .get("kind")
                        .and_then(Json::as_str)
                        .and_then(BotItemKind::from_key)
                    {
                        Some(k) => k,
                        None => {
                            eprintln!("skipping corrupt bot item {id}: unknown kind");
                            return None;
                        }
                    };
                    let status = match item.get("status") {
                        Some(v) => match v.as_str().and_then(BotItemStatus::from_key) {
                            Some(s) => s,
                            None => {
                                eprintln!("skipping corrupt bot item {id}: unknown status");
                                return None;
                            }
                        },
                        None => BotItemStatus::Open,
                    };
                    let title = item
                        .get("title")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let verdict = match item.get("verdict") {
                        Some(Json::Null) | None => None,
                        Some(v) => match v.as_str().and_then(BotItemVerdict::from_key) {
                            Some(verdict) => Some(verdict),
                            None => {
                                eprintln!("skipping corrupt bot item {id}: unknown verdict");
                                return None;
                            }
                        },
                    };
                    let note = item
                        .get("note")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let version = match item.get("version") {
                        Some(Json::Number(n)) if n.is_finite() && *n >= 1.0 && n.fract() == 0.0 => {
                            *n as u64
                        }
                        Some(_) => {
                            eprintln!("skipping corrupt bot item {id}: invalid version");
                            return None;
                        }
                        None => 1,
                    };
                    let created_at = match item.get("createdAt") {
                        Some(Json::Number(n)) if *n >= 0.0 => *n as u64,
                        _ => 0,
                    };
                    let updated_at = match item.get("updatedAt") {
                        Some(Json::Number(n)) if *n >= 0.0 => *n as u64,
                        _ => created_at,
                    };
                    Some(BotItemRecord {
                        id,
                        from_bot,
                        to_bot,
                        worktree,
                        branch,
                        kind,
                        status,
                        title,
                        verdict,
                        note,
                        version,
                        created_at,
                        updated_at,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let active_session = json
        .get("activeSession")
        .and_then(Json::as_str)
        .map(str::to_owned);

    Ok(PersistedState {
        schedule_history: json
            .get("scheduleHistory")
            .and_then(Json::as_array)
            .map(|a| {
                a.iter()
                    .map(decode_schedule_run)
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default(),
        schedule_runs: json
            .get("scheduleRuns")
            .and_then(Json::as_object)
            .map(|runs| {
                runs.iter()
                    .filter_map(|(key, value)| {
                        value.as_object()?;
                        Some((
                            key.clone(),
                            ScheduleRunState {
                                last_run_at: value
                                    .get("lastRunAt")
                                    .and_then(parse_schedule_timestamp),
                                last_status: value
                                    .get("lastStatus")
                                    .and_then(Json::as_str)
                                    .map(str::to_owned),
                                next_run_at: value
                                    .get("nextRunAt")
                                    .and_then(parse_schedule_timestamp),
                            },
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default(),
        version,
        projects,
        visible_worktrees,
        ui,
        agent_tabs,
        bots,
        dispatches,
        items,
        sessions,
        active_session,
        inbox,
    })
}

// JSON's f64 numbers cannot represent every u64. Preserve large values as decimal strings.
fn schedule_timestamp(at: u64) -> Json {
    if at <= (1_u64 << 53) {
        Json::Number(at as f64)
    } else {
        Json::String(at.to_string())
    }
}

fn parse_schedule_timestamp(value: &Json) -> Option<u64> {
    match value {
        Json::Number(n)
            if n.is_finite() && *n >= 0.0 && *n <= (1_u64 << 53) as f64 && n.fract() == 0.0 =>
        {
            Some(*n as u64)
        }
        Json::String(s) => s.parse().ok(),
        _ => None,
    }
}

/// 从磁盘加载状态文件；文件不存在时返回空默认状态。
///
/// # Errors
///
/// 文件无法读取或 JSON 格式错误时返回原因说明。
pub fn load_state(path: &Path) -> Result<PersistedState, String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(PersistedState::default());
        }
        Err(err) => return Err(format!("读取 {} 失败：{err}", path.display())),
    };
    let json =
        Json::parse(&text).ok_or_else(|| format!("解析 {} 失败：无效 JSON", path.display()))?;
    decode_state(&json)
}

/// 将状态原子写入磁盘：先写同目录临时文件并 `sync_all`，再改名覆盖目标文件。
///
/// # Errors
///
/// 目录创建、临时文件写入、落盘或原子重命名失败时返回原因说明。
pub fn save_state(path: &Path, state: &PersistedState) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|err| format!("创建状态目录 {} 失败：{err}", parent.display()))?;

    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp = parent.join(format!(".ade-state.{pid}.{seq}.tmp"));
    let body = encode_state(state).write(2);

    let write_res = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(body.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("写入临时状态文件 {} 失败：{err}", tmp.display()));
    }

    if let Err(err) = fs::rename(&tmp, path) {
        // Windows 上目标文件存在时 `rename` 可能失败，回退为删除后重命名前先尝试直接替换。
        #[cfg(windows)]
        {
            if path.exists() {
                let _ = fs::remove_file(path);
                if fs::rename(&tmp, path).is_ok() {
                    return Ok(());
                }
            }
        }
        let _ = fs::remove_file(&tmp);
        return Err(format!("原子替换状态文件 {} 失败：{err}", path.display()));
    }
    Ok(())
}

/// 根据路径推导默认项目显示名。
#[must_use]
pub fn default_name(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

pub(crate) fn encode_schedule_run(r: &crate::schedule::ScheduleRunRecord) -> Json {
    use crate::schedule::ScheduleTriggerKind;
    let mut fields = vec![
        ("id", Json::String(r.id.clone())),
        ("botId", Json::String(r.bot_id.clone())),
        ("scheduleId", Json::String(r.schedule_id.clone())),
        ("scheduleTitle", Json::String(r.schedule_title.clone())),
        (
            "trigger",
            Json::String(
                match r.trigger {
                    ScheduleTriggerKind::Scheduled => "scheduled",
                    ScheduleTriggerKind::Manual => "manual",
                }
                .into(),
            ),
        ),
        ("status", Json::String(r.status.as_key().into())),
        ("startedAt", schedule_timestamp(r.started_at)),
    ];
    if let Some(at) = r.finished_at {
        fields.push(("finishedAt", schedule_timestamp(at)));
    }
    for (key, val) in [
        ("sessionId", &r.session_id),
        ("summary", &r.summary),
        ("errorCode", &r.error_code),
    ] {
        if let Some(val) = val {
            fields.push((key, Json::String(val.clone())));
        }
    }
    Json::object(fields)
}
pub(crate) fn decode_schedule_run(j: &Json) -> Result<crate::schedule::ScheduleRunRecord, String> {
    use crate::schedule::{ScheduleRunRecord, ScheduleRunStatus, ScheduleTriggerKind};
    let string = |k| {
        j.get(k)
            .and_then(Json::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("invalid schedule run {k}"))
    };
    Ok(ScheduleRunRecord {
        id: string("id")?,
        bot_id: string("botId")?,
        schedule_id: string("scheduleId")?,
        schedule_title: string("scheduleTitle")?,
        trigger: match string("trigger")?.as_str() {
            "scheduled" => ScheduleTriggerKind::Scheduled,
            "manual" => ScheduleTriggerKind::Manual,
            _ => return Err("invalid schedule trigger".into()),
        },
        status: match string("status")?.as_str() {
            "running" => ScheduleRunStatus::Running,
            "succeeded" => ScheduleRunStatus::Succeeded,
            "failed" => ScheduleRunStatus::Failed,
            "skipped_busy" => ScheduleRunStatus::SkippedBusy,
            _ => return Err("invalid schedule status".into()),
        },
        started_at: j
            .get("startedAt")
            .and_then(parse_schedule_timestamp)
            .ok_or("invalid startedAt")?,
        finished_at: j.get("finishedAt").and_then(parse_schedule_timestamp),
        session_id: string("sessionId").ok(),
        summary: string("summary").ok(),
        error_code: string("errorCode").ok(),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn repo_preferences_roundtrip_and_legacy() {
        let mut state = PersistedState::default();
        state.ui.bots_repo_url = Some("https://example.com/bots.git".into());
        state.ui.bots_auto_sync = false;
        assert_eq!(decode_state(&encode_state(&state)).unwrap().ui, state.ui);
        for raw in [
            r#"{"version":1}"#,
            r#"{"version":1,"ui":{}}"#,
            r#"{"version":1,"ui":{"botsRepoUrl":""}}"#,
            r#"{"version":1,"ui":{"botsRepoUrl":"   "}}"#,
        ] {
            let ui = decode_state(&Json::parse(raw).unwrap()).unwrap().ui;
            assert!(ui.bots_auto_sync);
            assert_eq!(ui.bots_repo_url, None);
        }
    }

    use super::*;
    use winc_agent::Backend;

    #[test]
    fn bots_root_round_trip_and_legacy_default() {
        let mut state = PersistedState::default();
        state.ui.bots_root = Some(PathBuf::from("shared bots/机器人"));
        let encoded = encode_state(&state);
        assert_eq!(
            encoded
                .get("ui")
                .unwrap()
                .get("botsRoot")
                .and_then(Json::as_str),
            Some("shared bots/机器人")
        );
        assert_eq!(decode_state(&encoded).unwrap().ui, state.ui);
        for raw in [
            r#"{"version":1,"ui":{}}"#,
            r#"{"version":1}"#,
            r#"{"version":1,"ui":{"botsRoot":null}}"#,
        ] {
            assert_eq!(
                decode_state(&Json::parse(raw).unwrap())
                    .unwrap()
                    .ui
                    .bots_root,
                None
            );
        }
        state.ui.bots_root = None;
        assert_eq!(
            decode_state(&encode_state(&state)).unwrap().ui.bots_root,
            None
        );
    }

    fn temp_file(name: &str) -> PathBuf {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir()
            .join(format!("winc-ade-store-test-{}-{seq}", std::process::id()))
            .join(name)
    }

    #[test]
    fn round_trips_state_atomically_and_resets_live_status() {
        let path = temp_file("ade-state.json");
        let state = PersistedState {
            version: STATE_SCHEMA_VERSION,
            schedule_runs: BTreeMap::new(),
            schedule_history: Vec::new(),
            projects: vec![ProjectRecord {
                root: PathBuf::from("/repo/demo"),
                name: "demo".to_owned(),
                last_opened_at: 1_700_000_000,
                color: Some(3),
                backend: Some(Backend::Claude),
            }],
            visible_worktrees: BTreeMap::new(),
            ui: UiPreferences {
                nav_ratio: Some(0.18),
                right_ratio: Some(0.22),
                ipc_enabled: false,
                ..UiPreferences::default()
            },
            agent_tabs: vec![SavedAgentTab {
                bot_id: Some("bot-a".into()),
                worktree: PathBuf::from("/repo/demo.worktrees/feat"),
                backend: Backend::Codex,
                session_id: "01a2b155-real-id".to_owned(),
                title: "Fix bug".to_owned(),
                active: true,
                order: 7,
            }],
            bots: vec![BotRecord {
                id: "bot-1".to_owned(),
                name: "小秘书".to_owned(),
                avatar: Some("sparkles".to_owned()),
                color: Some(5),
                backend: Backend::Codex,
                workspace_dir: Some(PathBuf::from("/bots/assistant")),
                system_prompt: "帮助整理任务".to_owned(),
                memory_enabled: true,
                sessions: vec![BotSessionRecord {
                    id: "bot-s-1".to_owned(),
                    title: "主聊天".to_owned(),
                    updated_at: 1_700_000_200,
                }],
                created_at: 1_700_000_100,
            }],
            dispatches: Vec::new(),
            items: Vec::new(),
            sessions: vec![SessionRecord {
                id: "s-1".to_owned(),
                backend: Backend::Claude,
                provider_session_id: Some("prov-42".to_owned()),
                project_root: PathBuf::from("/repo/demo"),
                worktree_path: PathBuf::from("/repo/demo.worktrees/feat"),
                title: "Fix bug".to_owned(),
                status: SessionStatus::Running,
                active_turn: Some("t-1".to_owned()),
                last_turn_status: None,
                last_error: None,
                pending_approvals: vec![7],
                pending_elicitations: vec![],
                updated_at: 1_700_000_123,
            }],
            active_session: Some("s-1".to_owned()),
            inbox: vec![InboxItem {
                id: "i-1".to_owned(),
                kind: InboxKind::ApprovalPending,
                session_id: "s-1".to_owned(),
                title: "Command approval".to_owned(),
                summary: "cargo test".to_owned(),
                request_id: Some(7),
                state: InboxState::Unread,
                created_at: 1_700_000_124,
            }],
        };

        save_state(&path, &state).expect("save should succeed");
        let loaded = load_state(&path).expect("load should succeed");

        assert_eq!(loaded.version, STATE_SCHEMA_VERSION);
        assert_eq!(loaded.projects, state.projects);
        assert_eq!(loaded.ui.nav_ratio, Some(0.18));
        assert_eq!(loaded.ui.right_ratio, Some(0.22));
        assert!(!loaded.ui.ipc_enabled);
        assert_eq!(loaded.agent_tabs, state.agent_tabs);
        assert_eq!(loaded.bots, state.bots);
        assert_eq!(loaded.active_session, state.active_session);
        assert_eq!(loaded.inbox, state.inbox);
        assert_eq!(loaded.sessions.len(), 1);
        assert_eq!(loaded.sessions[0].backend, Backend::Claude);
        assert_eq!(loaded.sessions[0].status, SessionStatus::Idle);
        assert!(loaded.sessions[0].active_turn.is_none());
        assert!(loaded.sessions[0].pending_approvals.is_empty());

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn missing_file_returns_default_and_corrupt_json_errors() {
        let missing = temp_file("does-not-exist.json");
        assert_eq!(load_state(&missing).unwrap(), PersistedState::default());

        let bad = temp_file("corrupt.json");
        fs::create_dir_all(bad.parent().unwrap()).unwrap();
        fs::write(&bad, "{not json").unwrap();
        assert!(load_state(&bad).is_err());

        let _ = fs::remove_dir_all(bad.parent().unwrap());
    }

    #[test]
    fn dispatch_optional_fields_round_trip_and_missing_fields_default_none() {
        let path = temp_file("ade-state-dispatch.json");
        let state = PersistedState {
            dispatches: vec![DispatchRecord {
                id: "dispatch-9".to_owned(),
                repo: PathBuf::from("/repo/demo"),
                branch: "feat/args".to_owned(),
                base_ref: Some("winc-ade".to_owned()),
                worktree: PathBuf::from("/repo/demo.worktrees/args"),
                backend: Backend::Codex,
                brief: "do work".to_owned(),
                from_bot: Some("bot-2".to_owned()),
                model: Some("gpt-5.4".to_owned()),
                effort: Some("high".to_owned()),
                permissions: Some("full".to_owned()),
                fallback_backends: vec![Backend::Claude, Backend::Antigravity],
                session_id: "session-10".to_owned(),
                status: DispatchStatus::Running,
                summary: None,
                error_code: Some("quota_exceeded".to_owned()),
                retry_at: Some("4:09 AM".to_owned()),
                requested_backend: Some(Backend::Codex),
                fallback_reason: Some("quota_exceeded".to_owned()),
                created_at: 1_700_000_001,
                updated_at: 1_700_000_002,
            }],
            ..PersistedState::default()
        };
        save_state(&path, &state).expect("save dispatch state");
        let loaded = load_state(&path).expect("load dispatch state");
        assert_eq!(loaded.dispatches, state.dispatches);

        // 旧 JSON 缺失新增可选字段时应向后兼容为 None / 空数组。
        let legacy = Json::parse(
            r#"{
                "version": 1,
                "dispatches": [{
                    "id": "dispatch-3",
                    "repo": "/repo/demo",
                    "branch": "feat/old",
                    "worktree": "/repo/demo.worktrees/old",
                    "backend": "codex",
                    "brief": "old task",
                    "sessionId": "session-7",
                    "status": "completed",
                    "createdAt": 100,
                    "updatedAt": 101
                }]
            }"#,
        )
        .expect("parse legacy json");
        let decoded = decode_state(&legacy).expect("decode legacy state");
        assert_eq!(decoded.dispatches.len(), 1);
        assert_eq!(decoded.dispatches[0].base_ref, None);
        assert_eq!(decoded.dispatches[0].model, None);
        assert_eq!(decoded.dispatches[0].effort, None);
        assert_eq!(decoded.dispatches[0].permissions, None);
        assert!(decoded.dispatches[0].fallback_backends.is_empty());
        assert_eq!(decoded.dispatches[0].error_code, None);
        assert_eq!(decoded.dispatches[0].retry_at, None);
        assert_eq!(decoded.dispatches[0].requested_backend, None);
        assert_eq!(decoded.dispatches[0].fallback_reason, None);

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn bot_items_round_trip_and_missing_items_default_empty() {
        let path = temp_file("ade-state-items.json");
        let state = PersistedState {
            items: vec![
                BotItemRecord {
                    id: "item-1".to_owned(),
                    from_bot: "bot-2".to_owned(),
                    to_bot: "bot-3".to_owned(),
                    worktree: Some(PathBuf::from("/repo/demo.worktrees/feat")),
                    branch: Some("feat/review".to_owned()),
                    kind: BotItemKind::Review,
                    status: BotItemStatus::Open,
                    title: "审查 Task 16".to_owned(),
                    verdict: None,
                    note: "请重点看乐观锁".to_owned(),
                    version: 1,
                    created_at: 1_700_000_010,
                    updated_at: 1_700_000_010,
                },
                BotItemRecord {
                    id: "item-2".to_owned(),
                    from_bot: "bot-2".to_owned(),
                    to_bot: "bot-1".to_owned(),
                    worktree: None,
                    branch: None,
                    kind: BotItemKind::Task,
                    status: BotItemStatus::Done,
                    title: "归档说明".to_owned(),
                    verdict: Some(BotItemVerdict::Pass),
                    note: "已通过".to_owned(),
                    version: 2,
                    created_at: 1_700_000_020,
                    updated_at: 1_700_000_030,
                },
            ],
            ..PersistedState::default()
        };
        save_state(&path, &state).expect("save items state");
        let loaded = load_state(&path).expect("load items state");
        assert_eq!(loaded.items, state.items);

        let legacy = Json::parse(r#"{"version": 1, "projects": []}"#).expect("parse legacy json");
        let decoded = decode_state(&legacy).expect("decode legacy state");
        assert!(decoded.items.is_empty());

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn corrupt_bot_items_are_skipped_without_falling_back_to_open() {
        let raw = r#"{
            "version": 1,
            "projects": [],
            "items": [
                {
                    "id": "item-bad-status",
                    "fromBot": "bot-2",
                    "toBot": "bot-3",
                    "kind": "review",
                    "status": "archived",
                    "title": "bad status",
                    "version": 2
                },
                {
                    "id": "item-bad-version",
                    "fromBot": "bot-2",
                    "toBot": "bot-3",
                    "kind": "task",
                    "status": "open",
                    "title": "bad version",
                    "version": 0
                },
                {
                    "id": "item-bad-verdict",
                    "fromBot": "bot-2",
                    "toBot": "bot-3",
                    "kind": "review",
                    "status": "done",
                    "title": "bad verdict",
                    "verdict": "maybe",
                    "version": 2
                },
                {
                    "id": "item-bad-kind",
                    "fromBot": "bot-2",
                    "toBot": "bot-3",
                    "kind": "unknown_kind",
                    "status": "open",
                    "title": "bad kind",
                    "version": 1
                },
                {
                    "id": "item-ok",
                    "fromBot": "bot-2",
                    "toBot": "bot-3",
                    "kind": "task",
                    "status": "done",
                    "title": "valid done",
                    "verdict": "pass",
                    "worktree": "",
                    "branch": "",
                    "version": 3
                }
            ]
        }"#;
        let json = Json::parse(raw).expect("parse corrupt items json");
        let decoded = decode_state(&json).expect("decode state with corrupt items");
        assert_eq!(decoded.items.len(), 1);
        let ok = &decoded.items[0];
        assert_eq!(ok.id, "item-ok");
        assert_eq!(ok.status, BotItemStatus::Done);
        assert_eq!(ok.verdict, Some(BotItemVerdict::Pass));
        assert_eq!(ok.worktree, None);
        assert_eq!(ok.branch, None);
        assert_eq!(ok.version, 3);
    }

    #[test]
    fn migrate_legacy_data_copies_idempotently_and_rewrites_bot_links() {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "krabo-migrate-test-{}-{seq}",
            std::process::id()
        ));
        let legacy_dir = root.join("winc");
        let krabo_dir = root.join("krabo");
        let _ = fs::remove_dir_all(&root);

        let bot_skills = legacy_dir.join(LEGACY_BOTS_DIR).join("bot-1").join("skills");
        let bot_agents = legacy_dir.join(LEGACY_BOTS_DIR).join("bot-1").join(".agents");
        fs::create_dir_all(&bot_skills).unwrap();
        fs::create_dir_all(&bot_agents).unwrap();
        fs::write(legacy_dir.join(LEGACY_STATE_FILE), r#"{"version":1}"#).unwrap();
        fs::write(legacy_dir.join(LEGACY_NAV_TREE_FILE), r#"{"version":1}"#).unwrap();
        fs::write(legacy_dir.join(LEGACY_DELIVERY_FILE), r#"{"closed":[]}"#).unwrap();
        fs::write(bot_skills.join("note.txt"), "hello").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&bot_skills, bot_agents.join("skills")).unwrap();

        migrate_legacy_data_in(&legacy_dir, &krabo_dir).expect("first migration");
        assert_eq!(
            fs::read_to_string(krabo_dir.join(KRABO_STATE_FILE)).unwrap(),
            r#"{"version":1}"#
        );
        assert_eq!(
            fs::read_to_string(krabo_dir.join(KRABO_NAV_TREE_FILE)).unwrap(),
            r#"{"version":1}"#
        );
        assert_eq!(
            fs::read_to_string(krabo_dir.join(KRABO_DELIVERY_FILE)).unwrap(),
            r#"{"closed":[]}"#
        );
        assert_eq!(
            fs::read_to_string(
                krabo_dir
                    .join(KRABO_BOTS_DIR)
                    .join("bot-1")
                    .join("skills")
                    .join("note.txt")
            )
            .unwrap(),
            "hello"
        );
        // Legacy files stay intact for rollback safety.
        assert!(legacy_dir.join(LEGACY_STATE_FILE).is_file());
        #[cfg(unix)]
        {
            let migrated_link = fs::read_link(
                krabo_dir
                    .join(KRABO_BOTS_DIR)
                    .join("bot-1")
                    .join(".agents")
                    .join("skills"),
            )
            .unwrap();
            assert_eq!(
                migrated_link,
                krabo_dir.join(KRABO_BOTS_DIR).join("bot-1").join("skills")
            );
        }

        // Second migration must never overwrite newer target files.
        fs::write(krabo_dir.join(KRABO_STATE_FILE), r#"{"version":2}"#).unwrap();
        migrate_legacy_data_in(&legacy_dir, &krabo_dir).expect("second migration");
        assert_eq!(
            fs::read_to_string(krabo_dir.join(KRABO_STATE_FILE)).unwrap(),
            r#"{"version":2}"#
        );

        let _ = fs::remove_dir_all(&root);
    }
}
