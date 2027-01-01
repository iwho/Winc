//! Winc ADE 运行时的核心领域模型与命令/事件/快照契约。
//!
//! 本模块保持严格 UI 无关，既用于进程内协调线程，也可作为未来独立守护进程
//! `winc-aded` 的 IPC 边界类型。

use std::collections::BTreeMap;
use std::path::PathBuf;

use winc_agent::{ApprovalDecision, Backend, ElicitationResponse, PermissionMode, TurnStatus};

/// 最大单文件 unified diff 文本字节上限（超过则截断并标记 `truncated`）。
pub const MAX_DIFF_BYTES: usize = 512 * 1024;

/// 单个会话内存中保留的对话转录最大条数。
pub const MAX_TRANSCRIPT_ITEMS: usize = 200;

/// 单条转录文本或输出的最大 UTF-8 字节数。
pub const MAX_TRANSCRIPT_TEXT_BYTES: usize = 64 * 1024;

/// 内存对话转录条目的展示类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscriptKind {
    /// 用户发送的消息。
    User,
    /// Agent 回复正文。
    Message,
    /// Agent 过程说明。
    Commentary,
    /// 命令或测试执行。
    Command,
    /// 文件修改。
    FileChange,
    /// 工具调用。
    Tool,
    /// 错误信息。
    Error,
}

/// 单个会话的一条轻量级内存转录记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptEntry {
    /// 会话内唯一条目 ID（来自提供商 item ID 或本地序号）。
    pub id: String,
    /// 条目类别。
    pub kind: TranscriptKind,
    /// 主文本内容（消息、命令或工具名）。
    pub text: String,
    /// 可选输出或补丁摘要（有界）。
    pub output: String,
    /// 是否已完成。
    pub done: bool,
    /// 关联的改动文件路径列表。
    pub files: Vec<String>,
}

/// 运行时操作错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeError {
    /// 运行时通道已关闭或已退出。
    Disconnected,
    /// 目标会话不存在。
    SessionNotFound(String),
    /// 目标项目不存在。
    ProjectNotFound(PathBuf),
    /// 目标审批请求不存在或已失效。
    ApprovalNotFound(u64),
    /// 目标提问请求不存在或已失效。
    ElicitationNotFound(u64),
    /// 后台 Agent 提供商拒绝或连接失败。
    Provider(String),
    /// Git / Worktree / Diff 操作失败。
    Git(String),
    /// 状态持久化读写失败。
    Persistence(String),
    /// 参数无效。
    InvalidArgument(String),
}

impl std::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disconnected => f.write_str("runtime disconnected"),
            Self::SessionNotFound(id) => write!(f, "session not found: {id}"),
            Self::ProjectNotFound(path) => write!(f, "project not found: {}", path.display()),
            Self::ApprovalNotFound(id) => write!(f, "approval not found: {id}"),
            Self::ElicitationNotFound(id) => write!(f, "elicitation not found: {id}"),
            Self::Provider(msg) => write!(f, "provider error: {msg}"),
            Self::Git(msg) => write!(f, "git error: {msg}"),
            Self::Persistence(msg) => write!(f, "persistence error: {msg}"),
            Self::InvalidArgument(msg) => write!(f, "invalid argument: {msg}"),
        }
    }
}

impl std::error::Error for RuntimeError {}

/// 已登记的项目记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRecord {
    /// 项目根目录。
    pub root: PathBuf,
    /// 显示名称（默认取目录名）。
    pub name: String,
    /// 最近一次活跃时间（Unix 秒）。
    pub last_opened_at: u64,
    /// 可选徽章背景色槽位下标（对应主题调色板 `badges`；`None` 时自动去撞分配）。
    pub color: Option<u8>,
    /// 可选默认客户端后端（未设置时派工回退到来源 Bot 的 backend，手动新建会话仍可自由切换）。
    pub backend: Option<Backend>,
}

/// 仓库工作树快照记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRecord {
    /// 工作树绝对路径。
    pub path: PathBuf,
    /// 当前签出的分支名（游离 HEAD 或裸仓库时为 `None`）。
    pub branch: Option<String>,
    /// `HEAD` 提交哈希（无提交时为 `None`）。
    pub oid: Option<String>,
    /// 是否被 `git worktree lock` 锁定。
    pub locked: bool,
    /// 目录是否已丢失（可 prune）。
    pub prunable: bool,
}

/// Worktree 删除前检查摘要。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorktreeCheckSummary {
    /// 修改或已暂存文件数。
    pub changed: usize,
    /// 未跟踪文件数。
    pub untracked: usize,
    /// 分支是否已合并。
    pub merged: bool,
    /// 游离 `HEAD` 上不可达提交数。
    pub unreachable: usize,
}

/// 会话运行状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionStatus {
    /// 已记录但当前未建立活跃进程连接。
    #[default]
    Idle,
    /// 正在建立提供商连接或打开会话。
    Starting,
    /// 会话已就绪，等待发送指令。
    Ready,
    /// 当前正在执行 Turn。
    Running,
    /// 等待用户审批或提问答复。
    WaitingInput,
    /// 连接已断开或发生错误。
    Disconnected,
}

impl SessionStatus {
    /// 持久化使用的稳定字符串键。
    #[must_use]
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Running => "running",
            Self::WaitingInput => "waiting_input",
            Self::Disconnected => "disconnected",
        }
    }

    /// 从持久化字符串键解析。
    #[must_use]
    pub fn from_key(key: &str) -> Self {
        match key {
            "starting" => Self::Starting,
            "ready" => Self::Ready,
            "running" => Self::Running,
            "waiting_input" => Self::WaitingInput,
            "disconnected" => Self::Disconnected,
            _ => Self::Idle,
        }
    }
}

/// 运行时管理的会话记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    /// 运行时分配的稳定会话 ID。
    pub id: String,
    /// 所属提供商类型。
    pub backend: Backend,
    /// 提供商返回的会话 ID（尚未打开时为 `None`）。
    pub provider_session_id: Option<String>,
    /// 关联的仓库主目录。
    pub project_root: PathBuf,
    /// 实际运行工作目录（主工作树或附属 worktree）。
    pub worktree_path: PathBuf,
    /// 会话标题。
    pub title: String,
    /// 当前运行状态。
    pub status: SessionStatus,
    /// 最近活跃 Turn ID。
    pub active_turn: Option<String>,
    /// 最近结束的 Turn 状态。
    pub last_turn_status: Option<TurnStatus>,
    /// 最近一次错误摘要（脱敏后）。
    pub last_error: Option<String>,
    /// 待处理的全局审批 ID 列表。
    pub pending_approvals: Vec<u64>,
    /// 待处理的全局提问 ID 列表。
    pub pending_elicitations: Vec<u64>,
    /// 最近更新时间戳（Unix 秒）。
    pub updated_at: u64,
}

/// 收件箱条目分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxKind {
    /// 有待用户决策的审批请求。
    ApprovalPending,
    /// 有待用户填写的结构化提问。
    ElicitationPending,
    /// 某个 Turn 已完成。
    TurnCompleted,
    /// 某个 Turn 失败或异常中断。
    TurnFailed,
    /// Bot Item 任务单创建、转派或完成回执。
    BotItem,
}

impl InboxKind {
    /// 持久化使用的稳定字符串键。
    #[must_use]
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::ApprovalPending => "approval_pending",
            Self::ElicitationPending => "elicitation_pending",
            Self::TurnCompleted => "turn_completed",
            Self::TurnFailed => "turn_failed",
            Self::BotItem => "bot_item",
        }
    }

    /// 从持久化字符串键解析。
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "approval_pending" => Some(Self::ApprovalPending),
            "elicitation_pending" => Some(Self::ElicitationPending),
            "turn_completed" => Some(Self::TurnCompleted),
            "turn_failed" => Some(Self::TurnFailed),
            "bot_item" => Some(Self::BotItem),
            _ => None,
        }
    }
}

/// 收件箱条目状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InboxState {
    /// 未读。
    #[default]
    Unread,
    /// 已读。
    Read,
    /// 已归档。
    Archived,
}

impl InboxState {
    /// 持久化使用的稳定字符串键。
    #[must_use]
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Unread => "unread",
            Self::Read => "read",
            Self::Archived => "archived",
        }
    }

    /// 从持久化字符串键解析。
    #[must_use]
    pub fn from_key(key: &str) -> Self {
        match key {
            "read" => Self::Read,
            "archived" => Self::Archived,
            _ => Self::Unread,
        }
    }
}

/// 统一的持久化收件箱条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxItem {
    /// 稳定条目 ID。
    pub id: String,
    /// 条目类别。
    pub kind: InboxKind,
    /// 关联的运行时会话 ID。
    pub session_id: String,
    /// 简短标题。
    pub title: String,
    /// 摘要详情。
    pub summary: String,
    /// 若来自审批或提问请求，记录运行时全局请求 ID（用于自动消解）。
    pub request_id: Option<u64>,
    /// 未读/已读/归档状态。
    pub state: InboxState,
    /// 创建时间（Unix 秒）。
    pub created_at: u64,
}

/// 只读 Diff 中的文件变更类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffChange {
    /// 新增文件。
    Added,
    /// 修改文件。
    Modified,
    /// 删除文件。
    Deleted,
    /// 重命名文件。
    Renamed,
    /// 未跟踪文件。
    Untracked,
    /// 存在冲突。
    Conflicted,
}

/// 只读 Diff 汇总中的单文件记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFileSummary {
    /// 相对仓库根目录的路径（无法相对化时保留原路径）。
    pub path: String,
    /// 绝对路径。
    pub full_path: PathBuf,
    /// 重命名前路径（如有）。
    pub from: Option<String>,
    /// 变更类型。
    pub change: DiffChange,
    /// 新增行数（二进制文件为 `None`）。
    pub added: Option<usize>,
    /// 删除行数（二进制文件为 `None`）。
    pub removed: Option<usize>,
}

/// 某个工作树相对于基准版本的变更文件汇总。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffReport {
    /// 查询的工作树路径。
    pub root: PathBuf,
    /// 基准版本（默认 `HEAD`）。
    pub base_ref: String,
    /// 变更文件列表。
    pub files: Vec<DiffFileSummary>,
}

/// 单文件的只读 unified diff 文本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    /// 查询的工作树路径。
    pub root: PathBuf,
    /// 基准版本（默认 `HEAD`）。
    pub base_ref: String,
    /// 目标文件路径。
    pub path: PathBuf,
    /// unified diff 原文（超限时截断）。
    pub patch: String,
    /// 内容是否因超过 [`MAX_DIFF_BYTES`] 被截断。
    pub truncated: bool,
}

/// 可选的后台提供商键解析 helper（用于把 [`Backend`] 转成持久化键）。
#[must_use]
pub fn backend_from_key(key: &str) -> Backend {
    match key {
        "claude" => Backend::Claude,
        "antigravity" => Backend::Antigravity,
        "opencode" => Backend::OpenCode,
        _ => Backend::Codex,
    }
}

/// 界面布局与显隐持久化偏好（随 `ade-state.json` 保存）。
#[derive(Debug, Clone, PartialEq)]
pub struct UiPreferences {
    /// 可选的共享 Bot 根目录；未设置时使用默认状态目录。
    pub bots_root: Option<PathBuf>,
    /// Optional shared Bot Git repository URL.
    pub bots_repo_url: Option<String>,
    /// Enables automatic synchronization when a repository is configured.
    pub bots_auto_sync: bool,
    /// Global local maintenance policy.
    pub maintenance: crate::maintenance::Policy,
    /// 上次选中的项目根目录。
    pub selected_project: Option<PathBuf>,
    /// 上次选中的工作树路径。
    pub selected_worktree: Option<PathBuf>,
    /// 左侧导航卡片占窗口内宽的比例（0.0..=1.0），未设置时默认 0.15。
    pub nav_ratio: Option<f32>,
    /// 右侧功能区/审阅区卡片占窗口内宽的比例（0.0..=1.0），未设置时默认 0.15。
    pub right_ratio: Option<f32>,
    /// 右侧 Diff 卡片是否展开。
    pub diff_open: bool,
    /// 是否在单进程模式下自动启动内嵌回环 IPC 监听（供 `winc-ade dispatch` 连接）。
    pub ipc_enabled: bool,
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            bots_root: None,
            bots_repo_url: None,
            bots_auto_sync: true,
            maintenance: Default::default(),
            selected_project: None,
            selected_worktree: None,
            nav_ratio: None,
            right_ratio: None,
            diff_open: true,
            ipc_enabled: true,
        }
    }
}

/// 持久化保存的原生 `winc-agent` 会话标签快照（关联真实客户端 session ID）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedAgentTab {
    /// 所属 Bot ID，普通工作区会话为空。
    pub bot_id: Option<String>,
    /// 所属工作树根目录。
    pub worktree: PathBuf,
    /// 客户端后端。
    pub backend: Backend,
    /// 客户端真实会话 ID（不含 `__pending__:` 占位标签）。
    pub session_id: String,
    /// 上次展示的标签标题。
    pub title: String,
    /// 是否为该工作树下当前激活的标签。
    pub active: bool,
    /// 全局单调顺序号（用于恢复 Tab 排列顺序）。
    pub order: u64,
}

/// 持久化保存的 Bot 子会话记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotSessionRecord {
    /// 子会话唯一 ID（或关联的客户端真实 `session_id`）。
    pub id: String,
    /// 子会话标题。
    pub title: String,
    /// 最后更新时间（Unix 秒）。
    pub updated_at: u64,
}

/// 持久化保存的 Bot 配置（如「小秘书」），不强制绑定 Git 仓库。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRecord {
    /// Bot 唯一 ID。
    pub id: String,
    /// Bot 显示名称。
    pub name: String,
    /// 可选预设头像标识（`None` 时默认显示名称首字符）。
    pub avatar: Option<String>,
    /// 可选头像背景色槽位下标（对应主题调色板 `badges`；`None` 时按名称/去撞自动分配）。
    pub color: Option<u8>,
    /// 默认使用的客户端后端。
    pub backend: Backend,
    /// 可选工作目录（未指定时默认使用独立 `ade-bots/<id>` 目录）。
    pub workspace_dir: Option<PathBuf>,
    /// 可选系统提示词 / 角色说明。
    pub system_prompt: String,
    /// 是否启用该 Bot 的内置记忆（`MEMORY.md` / `memory/*.md` 召回，默认 `true`）。
    pub memory_enabled: bool,
    /// 子会话列表。
    pub sessions: Vec<BotSessionRecord>,
    /// 创建时间（Unix 秒）。
    pub created_at: u64,
}

/// 创建 Bot 的原子请求（由运行时单线程分配 ID、校验并持久化）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCreateRequest {
    /// Bot 显示名称（去空白后不可为空）。
    pub name: String,
    /// 默认使用的客户端后端。
    pub backend: Backend,
    /// 可选外部工作目录（`None` 时使用独立 `ade-bots/<id>` 目录）。
    pub workspace_dir: Option<PathBuf>,
    /// 可选系统提示词 / 角色说明。
    pub system_prompt: String,
    /// 可选预设头像标识。
    pub avatar: Option<String>,
    /// 可选头像背景色槽位下标。
    pub color: Option<u8>,
    /// 是否启用该 Bot 的内置记忆（默认 `true`）。
    pub memory_enabled: bool,
}

/// 增量修改 Bot 的原子请求（未指定的字段保持不变，`Some(None)` 清空可选字段）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BotUpdateRequest {
    /// 目标 Bot ID。
    pub id: String,
    /// 可选新名称（`Some(name)` 时去空白后不可为空）。
    pub name: Option<String>,
    /// 可选新后端。
    pub backend: Option<Backend>,
    /// 可选工作目录更新（`None` 不变，`Some(None)` 清空，`Some(Some(p))` 设置）。
    pub workspace_dir: Option<Option<PathBuf>>,
    /// 可选系统提示词更新（`Some("")` 清空）。
    pub system_prompt: Option<String>,
    /// 可选头像更新（`None` 不变，`Some(None)` 清空，`Some(Some(a))` 设置）。
    pub avatar: Option<Option<String>>,
    /// 可选头像颜色更新（`None` 不变，`Some(None)` 清空，`Some(Some(c))` 设置）。
    pub color: Option<Option<u8>>,
    /// 可选记忆开关更新。
    pub memory_enabled: Option<bool>,
}

/// 派工任务状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchStatus {
    /// 已排队等待启动或打开会话。
    Queued,
    /// Worker 会话执行中。
    Running,
    /// Worker 会话已完成本轮任务。
    Completed,
    /// Worker 执行失败或被中断。
    Failed,
}

impl DispatchStatus {
    /// 稳定 JSON 字符串键。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    /// 从 JSON 字符串解析。
    #[must_use]
    pub fn from_key(raw: &str) -> Self {
        match raw {
            "running" => Self::Running,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            _ => Self::Queued,
        }
    }
}

/// 由 Bot 或外部 CLI 发起的隔离工作区派工请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchRequest {
    /// 目标 Git 仓库主目录。
    pub repo: PathBuf,
    /// 目标新分支名（创建隔离 Worktree）。
    pub branch: String,
    /// 可选基准分支或提交（新建 Worktree 时透传给 `git worktree add -b`）。
    pub base_ref: Option<String>,
    /// Worker 使用的客户端后端（省略时由运行时按「目标工作区默认 > 来源 Bot 默认 > 全局默认」解析；显式传入非默认值会被拒绝）。
    pub backend: Option<Backend>,
    /// 自包含任务说明（将作为 Worker 首条提示发送）。
    pub brief: String,
    /// 可选发起方 Bot ID（用于来源展示与 Inbox 回流标记）。
    pub from_bot: Option<String>,
    /// 可选显式 Worktree 路径（为空时按仓库与分支默认路径创建）。
    pub worktree_path: Option<PathBuf>,
    /// 可选模型 ID（透传至 Worker 会话）。
    pub model: Option<String>,
    /// 可选推理强度（透传至 Worker 会话）。
    pub effort: Option<String>,
    /// 可选权限模式（`"ask"` / `"auto"` / `"full"` / `"skip"`）。
    pub permissions: Option<String>,
    /// 显式配置的降级候选后端（已禁止派工自动切换；非空时将被运行时拒绝）。
    pub fallback_backends: Vec<Backend>,
}

/// 已持久化并跟踪状态的派工记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchRecord {
    /// 派工唯一 ID。
    pub id: String,
    /// 目标仓库主目录。
    pub repo: PathBuf,
    /// 工作分支名。
    pub branch: String,
    /// 可选基准分支或提交（仅记录新建 Worktree 时请求的基准 ref）。
    pub base_ref: Option<String>,
    /// 隔离 Worktree 目录。
    pub worktree: PathBuf,
    /// Worker 使用的客户端后端。
    pub backend: Backend,
    /// 任务 brief。
    pub brief: String,
    /// 可选发起方 Bot ID。
    pub from_bot: Option<String>,
    /// 可选模型 ID（透传至 Worker 会话）。
    pub model: Option<String>,
    /// 可选推理强度（透传至 Worker 会话）。
    pub effort: Option<String>,
    /// 可选权限模式（`"ask"` / `"auto"` / `"full"` / `"skip"`）。
    pub permissions: Option<String>,
    /// 显式配置的降级候选后端列表（按顺序尝试；为空时绝不自动切换）。
    pub fallback_backends: Vec<Backend>,
    /// 关联的运行时会话 ID。
    pub session_id: String,
    /// 当前派工状态。
    pub status: DispatchStatus,
    /// 完成/失败时的简要摘要。
    pub summary: Option<String>,
    /// 失败时的结构化稳定错误码（如 `quota_exceeded` / `auth_required`）。
    pub error_code: Option<String>,
    /// 额度耗尽时可安全展示的恢复时间提示。
    pub retry_at: Option<String>,
    /// 发生降级时最初请求的后端。
    pub requested_backend: Option<Backend>,
    /// 发生降级时的原因代码（如 `quota_exceeded` / `auth_required`）。
    pub fallback_reason: Option<String>,
    /// 创建时间（Unix 秒）。
    pub created_at: u64,
    /// 最后更新时间（Unix 秒）。
    pub updated_at: u64,
}

/// Bot Item 任务单类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotItemKind {
    /// 普通任务移交。
    Task,
    /// 主人确认实施方案。
    Plan,
    /// 绑定验收证据的合入单。
    Merge,
    /// 代码或方案审查移交。
    Review,
}

impl BotItemKind {
    /// 持久化与 CLI 使用的稳定字符串键。
    #[must_use]
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Plan => "plan",
            Self::Merge => "merge",
            Self::Review => "review",
        }
    }

    /// 从持久化或 CLI 字符串键解析。
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "task" => Some(Self::Task),
            "plan" => Some(Self::Plan),
            "merge" => Some(Self::Merge),
            "review" => Some(Self::Review),
            _ => None,
        }
    }
}

/// Bot Item 任务单状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BotItemStatus {
    /// 待处理。
    #[default]
    Open,
    /// 已完成。
    Done,
    /// 已取消。
    Cancelled,
}

impl BotItemStatus {
    /// 持久化与 CLI 使用的稳定字符串键。
    #[must_use]
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
        }
    }

    /// 从持久化或 CLI 字符串键解析。
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "open" => Some(Self::Open),
            "done" => Some(Self::Done),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

/// Bot Item 任务单完成结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotItemVerdict {
    /// 审查通过。
    Pass,
    /// 需要修改。
    ChangesRequested,
    /// 驳回。
    Reject,
}

impl BotItemVerdict {
    /// 持久化与 CLI 使用的稳定字符串键。
    #[must_use]
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::ChangesRequested => "changes_requested",
            Self::Reject => "reject",
        }
    }

    /// 从持久化或 CLI 字符串键解析。
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "pass" => Some(Self::Pass),
            "changes_requested" => Some(Self::ChangesRequested),
            "reject" => Some(Self::Reject),
            _ => None,
        }
    }
}

/// 创建 Bot Item 任务单的请求载荷。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotItemRequest {
    /// 发起方 Bot ID。
    pub from_bot: String,
    /// 接收方 Bot ID。
    pub to_bot: String,
    /// 可选关联工作树路径。
    pub worktree: Option<PathBuf>,
    /// 可选关联分支名。
    pub branch: Option<String>,
    /// 任务单类别。
    pub kind: BotItemKind,
    /// 任务单标题。
    pub title: String,
    /// 附加说明。
    pub note: String,
}

/// 已持久化的 Bot Item 任务单记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotItemRecord {
    /// 任务单唯一 ID（如 `"item-1"`）。
    pub id: String,
    /// 发起方 Bot ID。
    pub from_bot: String,
    /// 当前接收方 Bot ID。
    pub to_bot: String,
    /// 可选关联工作树路径。
    pub worktree: Option<PathBuf>,
    /// 可选关联分支名。
    pub branch: Option<String>,
    /// 任务单类别。
    pub kind: BotItemKind,
    /// 当前状态。
    pub status: BotItemStatus,
    /// 任务单标题。
    pub title: String,
    /// 完成时的结论（仅完成时可选）。
    pub verdict: Option<BotItemVerdict>,
    /// 说明或完成备注。
    pub note: String,
    /// 乐观锁版本号（创建时为 `1`，每次 `reassign` / `done` 递增 `+1`）。
    pub version: u64,
    /// 创建时间（Unix 秒）。
    pub created_at: u64,
    /// 最后更新时间（Unix 秒）。
    pub updated_at: u64,
}

/// 界面可即时拉取的只读运行时快照。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RuntimeSnapshot {
    /// Machine-local schedule cursors.
    pub schedule_runs: BTreeMap<String, crate::schedule::ScheduleRunState>,
    /// Independent schedule execution history.
    pub schedule_history: Vec<crate::schedule::ScheduleRunRecord>,
    /// 已登记项目列表。
    pub projects: Vec<ProjectRecord>,
    /// 按仓库主目录索引的 Worktree 列表缓存。
    pub worktrees: BTreeMap<PathBuf, Vec<WorktreeRecord>>,
    /// 每个仓库在侧栏中设为可见的工作树路径列表（持久化）。
    pub visible_worktrees: BTreeMap<PathBuf, Vec<PathBuf>>,
    /// 已保存的界面分栏与选中偏好。
    pub ui: UiPreferences,
    /// 已打开的原生 `winc-agent` 会话标签快照（关联真实客户端 session ID）。
    pub agent_tabs: Vec<SavedAgentTab>,
    /// 已创建的本地 Bot 列表（默认为空）。
    pub bots: Vec<BotRecord>,
    /// 已发起的 Bot 派工记录列表（最新在前）。
    pub dispatches: Vec<DispatchRecord>,
    /// Bot Item 任务单列表（最新在前）。
    pub items: Vec<BotItemRecord>,
    /// 全部会话记录（按更新顺序或创建顺序排列）。
    pub sessions: Vec<SessionRecord>,
    /// 当前激活会话 ID。
    pub active_session: Option<String>,
    /// 收件箱条目列表（最新在前）。
    pub inbox: Vec<InboxItem>,
    /// 按会话 ID 索引的轻量内存对话转录缓冲。
    pub transcripts: BTreeMap<String, Vec<TranscriptEntry>>,
    /// 最近一次 Diff 文件汇总报告。
    pub diff_report: Option<DiffReport>,
    /// 最近一次单文件只读 unified diff。
    pub file_diff: Option<FileDiff>,
    /// 状态是否已完成首次加载/初始化。
    pub initialized: bool,
}

/// 界面向运行时投递的命令。
#[derive(Debug, Clone)]
pub enum RuntimeCommand {
    /// Execute a schedule immediately without consuming its timer slot.
    RunScheduleNow {
        /// Owning Bot.
        bot_id: String,
        /// Schedule definition.
        schedule_id: String,
    },
    /// Atomically toggle a schedule definition.
    ToggleScheduleEnabled {
        /// Owning Bot.
        bot_id: String,
        /// Schedule definition.
        schedule_id: String,
    },
    /// Remove a definition while retaining history.
    DeleteSchedule {
        /// Owning Bot.
        bot_id: String,
        /// Schedule definition.
        schedule_id: String,
    },
    /// Reload all schedule definitions.
    ReloadSchedules,
    /// 空操作占位，用于验证命令通道链路。
    Ping,
    /// 登记或更新项目。
    AddProject {
        /// 项目根目录。
        root: PathBuf,
        /// 可选显示名。
        name: Option<String>,
    },
    /// 刷新指定仓库的 Worktree 列表。
    ListWorktrees {
        /// 仓库主目录。
        repo: PathBuf,
    },
    /// 创建新 Worktree（或检出已有分支）。
    CreateWorktree {
        /// 仓库主目录。
        repo: PathBuf,
        /// 分支名称。
        branch: String,
        /// 可选基准提交/分支（仅在创建新分支时生效）。
        base_ref: Option<String>,
        /// 是否创建新分支；为 `false` 时检出已有分支。
        create_branch: bool,
        /// 可选 Worktree 根目录覆盖（对应 `git.worktreeRoot`）。
        root_override: Option<String>,
        /// 需要从主工作树复制的被忽略文件 glob 列表。
        copy_ignored: Vec<String>,
    },
    /// 检查指定 Worktree 移除前状态。
    CheckWorktree {
        /// 仓库主目录。
        repo: PathBuf,
        /// 待检查的 Worktree 路径。
        path: PathBuf,
    },
    /// 移除指定 Worktree。
    RemoveWorktree {
        /// 仓库主目录。
        repo: PathBuf,
        /// 待移除的 Worktree 路径。
        path: PathBuf,
        /// 是否强制移除（`--force`）。
        force: bool,
    },
    /// 启动一个新会话并建立独立 `AgentProvider` 连接。
    StartSession {
        /// 所属提供商后端。
        backend: Backend,
        /// 仓库主目录。
        project_root: PathBuf,
        /// 实际运行工作目录（主工作树或附属 Worktree）。
        worktree_path: PathBuf,
        /// 可选初始标题。
        title: Option<String>,
    },
    /// 恢复已有会话记录并重新建立连接。
    ResumeSession {
        /// 运行时会话 ID。
        session_id: String,
    },
    /// 选择当前激活会话。
    SelectSession {
        /// 运行时会话 ID（`None` 表示取消选择）。
        session_id: Option<String>,
    },
    /// 向指定会话发送 prompt。
    SendPrompt {
        /// 运行时会话 ID。
        session_id: String,
        /// 用户输入文本。
        text: String,
        /// 可选模型 ID。
        model: Option<String>,
        /// 可选推理强度。
        effort: Option<String>,
        /// 权限模式。
        permissions: PermissionMode,
        /// 是否以只读规划模式运行。
        plan_mode: bool,
    },
    /// 中断指定会话的当前 Turn。
    StopTurn {
        /// 运行时会话 ID。
        session_id: String,
    },
    /// 响应全局审批 ID 对应的审批请求。
    RespondApproval {
        /// 运行时全局审批 ID。
        approval_id: u64,
        /// 用户决策。
        decision: ApprovalDecision,
    },
    /// 响应全局提问 ID 对应的结构化提问。
    RespondElicitation {
        /// 运行时全局提问 ID。
        elicitation_id: u64,
        /// 用户答复。
        response: ElicitationResponse,
    },
    /// 断开并关闭指定会话的后台连接（保留历史记录）。
    CloseSession {
        /// 运行时会话 ID。
        session_id: String,
    },
    /// 将指定收件箱条目标记为已读。
    MarkInboxRead {
        /// 收件箱条目 ID。
        id: String,
    },
    /// 归档指定收件箱条目。
    ArchiveInboxItem {
        /// 收件箱条目 ID。
        id: String,
    },
    /// 拉取指定工作树相对基准版本（默认 `HEAD`）的只读 Diff 文件列表。
    LoadDiffFiles {
        /// 工作树路径。
        root: PathBuf,
        /// 可选基准版本（为空时默认 `HEAD`）。
        base_ref: Option<String>,
    },
    /// 按需拉取单个文件的只读 unified diff 文本。
    LoadFileDiff {
        /// 工作树路径。
        root: PathBuf,
        /// 目标文件路径（绝对或相对 `root`）。
        path: PathBuf,
        /// 可选基准版本（为空时默认 `HEAD`）。
        base_ref: Option<String>,
    },
    /// 保存某个项目在侧栏中设为可见的工作树路径列表。
    SetVisibleWorktrees {
        /// 仓库主目录。
        repo: PathBuf,
        /// 可见工作树路径列表。
        paths: Vec<PathBuf>,
    },
    /// 设置某个项目/工作区的默认客户端后端（`None` 表示跟随来源 Bot）。
    SetProjectBackend {
        /// 仓库主目录。
        repo: PathBuf,
        /// 默认客户端后端；`None` 清空并回退到来源 Bot。
        backend: Option<Backend>,
    },
    /// 保存界面分栏宽度、Diff 开关及选中项目/工作树偏好。
    SaveUiPreferences(UiPreferences),
    /// 保存已打开的原生 `winc-agent` 会话标签列表（关联真实客户端 session ID）。
    SaveAgentTabs(Vec<SavedAgentTab>),
    /// 保存本地 Bot 列表（增删 Bot 及子会话）。
    SaveBots(Vec<BotRecord>),
    /// 原子创建单个 Bot（由运行时分配 ID、校验、写 Bot Home 并落盘）。
    CreateBot(BotCreateRequest),
    /// 原子增量修改单个 Bot（保留未指定字段及 `sessions` / `created_at`）。
    UpdateBot(BotUpdateRequest),
    /// 由 Bot 或 CLI 派发隔离 Worktree Worker 任务（完成后先落盘 Inbox 再推送事件）。
    DispatchTask(DispatchRequest),
    /// GUI 宿主在真实线程完成或失败时回写派工状态（同步落盘与 Inbox）。
    UpdateDispatchStatus {
        /// 派工记录 ID。
        dispatch_id: String,
        /// 新状态。
        status: DispatchStatus,
        /// 可选摘要。
        summary: Option<String>,
        /// 宿主真实客户端会话 ID（宿主托管模式下回填到派工记录的 `session_id`）。
        provider_session_id: Option<String>,
        /// 失败时的结构化稳定错误码（可选）。
        error_code: Option<String>,
        /// 额度耗尽时可安全展示的恢复时间提示（可选）。
        retry_at: Option<String>,
    },
    /// 上报最新的 CLI Agent 额度窗口快照（供派发前额度预检使用）。
    ReportAgentQuotas(Vec<crate::quota::AgentQuotaSnapshot>),
    /// 创建一条 Bot Item 任务单。
    CreateBotItem(BotItemRequest),
    /// 转派一条处于 `open` 状态的 Bot Item 任务单（带乐观锁版本校验）。
    ReassignBotItem {
        /// 任务单 ID。
        id: String,
        /// 新的接收方 Bot ID。
        to_bot: String,
        /// 可选更新备注。
        note: Option<String>,
        /// 期望的当前版本号。
        expected_version: u64,
    },
    /// 完成一条处于 `open` 状态的 Bot Item 任务单（带乐观锁版本校验）。
    CompleteBotItem {
        /// 任务单 ID。
        id: String,
        /// 可选结论。
        verdict: Option<BotItemVerdict>,
        /// 完成备注。
        note: String,
        /// 期望的当前版本号。
        expected_version: u64,
    },
    /// 优雅停止运行时并落盘状态。
    Shutdown,
}

/// 运行时向界面发送的统一事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeEvent {
    /// A durable schedule run changed.
    ScheduleRunUpdated(crate::schedule::ScheduleRunRecord),
    /// Schedule definitions were reloaded or modified.
    SchedulesChanged,
    /// 运行时状态已更新，界面应拉取最新快照并重绘。
    StateChanged,
    /// `Ping` 的回执。
    Pong,
    /// 某个仓库的 Worktree 列表已刷新。
    WorktreesUpdated {
        /// 仓库主目录。
        repo: PathBuf,
        /// 最新 Worktree 列表。
        worktrees: Vec<WorktreeRecord>,
    },
    /// Worktree 移除前检查结果。
    WorktreeChecked {
        /// 仓库主目录。
        repo: PathBuf,
        /// Worktree 路径。
        path: PathBuf,
        /// 检查摘要。
        summary: WorktreeCheckSummary,
    },
    /// Diff 文件汇总列表已刷新。
    DiffReportUpdated(DiffReport),
    /// 单文件只读 unified diff 已刷新。
    FileDiffUpdated(FileDiff),
    /// 新的 Bot 派工任务已创建。
    TaskDispatched(DispatchRecord),
    /// 已有派工任务状态或摘要已更新。
    DispatchUpdated(DispatchRecord),
    /// Bot Item 任务单已创建、转派或完成。
    BotItemUpdated(BotItemRecord),
    /// Bot 记录已通过原子命令创建或更新。
    BotUpdated(BotRecord),
    /// 运行时遇到可报告错误。
    Error(RuntimeError),
}
