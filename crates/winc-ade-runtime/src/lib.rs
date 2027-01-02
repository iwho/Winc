//! Winc ADE 的无界面运行时层。
//!
//! 本 crate 严格保持 UI 无关（不依赖 `winit`、`cpui-render`、`winc-app` 或 `winc-theme`），
//! 对外通过命令/事件/快照契约与 [`RuntimeTransport`] 接缝解耦界面线程与后台调度。
//! 默认在进程内单一协调线程中运行（[`InProcessTransport`]），同时提供独立守护进程
//! `winc-aded` 及其本地回环 IPC 传输实现（[`IpcTransport`]）。

pub mod bot_home;
pub mod bot_sync;
pub use bot_sync::{
    BotSyncError, BotSyncOutcome, ensure_bots_repo_bound, is_valid_git_repo_url,
    normalize_repo_url, sync_bots_repo,
};
pub mod codec;
pub mod delivery;
pub mod ipc;
pub mod maintenance;
pub mod quota;
pub mod schedule;
pub mod store;
pub mod transport;
pub mod types;
pub mod worktree;

use std::sync::Arc;

pub use bot_home::{
    BotHomePaths, BotMemoryError, BotMemoryRecall, DEFAULT_BOT_MEMORY_MAX_ITEMS,
    DEFAULT_BOT_MEMORY_MAX_TOKENS, MemoryWriteResult, append_bot_memory, build_bot_context,
    build_bot_context_with_workspaces, check_text_sensitive, default_bots_root,
    discover_bots_in_root, ensure_bot_home, ensure_bots_root_gitignore, estimate_tokens,
    forget_bot_memory, format_open_items_context, format_workspace_context, list_bot_skills,
    merge_discovered_bots, parse_bot_json, read_bot_soul, recall_bot_memory, resolve_bots_root,
};

pub use ipc::{
    DISCOVERY_VERSION, DaemonHandle, DaemonServer, DiscoveryRecord, EmbeddedIpcHandle,
    IpcTransport, default_discovery_path, legacy_discovery_path, read_discovery,
    resolve_cli_discovery_path, run_bot_cli, run_dispatch_cancel_cli, run_dispatch_cli,
    run_dispatch_retry_cli, run_dispatch_status_cli, run_item_cli, run_workspaces_cli,
};
pub use quota::{
    AgentQuotaSnapshot, QuotaBucket, format_countdown, format_window_label, parse_agy_usage_json,
    parse_codex_rate_limits_json, parse_iso8601_utc, probe_agy_quota, probe_codex_quota,
};
pub use schedule::{
    MAX_SCHEDULE_HISTORY, MissedRunPolicy, SCHEDULE_MISSED_GRACE_SECS, ScheduleOccurrences,
    ScheduleRecord, ScheduleRunRecord, ScheduleRunState, ScheduleRunStatus, ScheduleTriggerKind,
    collect_due_schedules, format_schedule_cadence, format_schedule_next_hint, load_bot_schedules,
    next_run_after, run_schedule_cli, save_bot_schedules, schedule_run_key, select_due_schedules,
};
pub use store::{
    KRABO_BOTS_DIR, KRABO_DELIVERY_FILE, KRABO_DISCOVERY_FILE, KRABO_NAV_TREE_FILE,
    KRABO_STATE_FILE, LEGACY_BOTS_DIR, LEGACY_DELIVERY_FILE, LEGACY_DISCOVERY_FILE,
    LEGACY_NAV_TREE_FILE, LEGACY_STATE_FILE, PersistedState, STATE_SCHEMA_VERSION,
    ade_state_path, delivery_path, krabo_state_dir, legacy_state_dir, load_state,
    migrate_legacy_data, migrate_legacy_data_in, save_state,
};
pub use transport::{
    DefaultProviderFactory, InProcessTransport, ProviderFactory, RuntimeConfig, RuntimeTransport,
    resolve_dispatch_backend,
};
pub use types::{
    BotCreateRequest, BotItemKind, BotItemRecord, BotItemRequest, BotItemStatus, BotItemVerdict,
    BotRecord, BotSessionRecord, BotUpdateRequest, DiffChange, DiffFileSummary, DiffReport,
    DispatchRecord, DispatchRequest, DispatchStatus, FileDiff, InboxItem, InboxKind, InboxState,
    MAX_DIFF_BYTES, MAX_TRANSCRIPT_ITEMS, MAX_TRANSCRIPT_TEXT_BYTES, ProjectRecord, RuntimeCommand,
    RuntimeError, RuntimeEvent, RuntimeSnapshot, SavedAgentTab, SessionRecord, SessionStatus,
    TranscriptEntry, TranscriptKind, UiPreferences, WorktreeCheckSummary, WorktreeRecord,
    backend_from_key,
};
pub use winc_agent::{ApprovalDecision, Backend, ElicitationResponse, PermissionMode, TurnStatus};

/// 面向外壳层的运行时客户端封装。
pub struct RuntimeClient {
    transport: Option<Box<dyn RuntimeTransport>>,
    initialized: bool,
}

impl Default for RuntimeClient {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for RuntimeClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeClient")
            .field("initialized", &self.initialized)
            .field("connected", &self.transport.is_some())
            .finish()
    }
}

impl RuntimeClient {
    /// 创建一个未启动后台线程的轻量客户端骨架（兼容最小单元测试）。
    #[must_use]
    pub fn new() -> Self {
        Self {
            transport: None,
            initialized: true,
        }
    }

    /// 使用默认提供商工厂启动进程内运行时。
    #[must_use]
    pub fn start_in_process(
        config: RuntimeConfig,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self::start_with_factory(config, Arc::new(DefaultProviderFactory), wake)
    }

    /// 使用指定 [`ProviderFactory`] 启动进程内运行时（便于测试注入 Mock 提供商）。
    #[must_use]
    pub fn start_with_factory(
        config: RuntimeConfig,
        factory: Arc<dyn ProviderFactory>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let transport = InProcessTransport::start(config, factory, wake);
        Self::with_transport(Box::new(transport))
    }

    /// 绑定自定义 [`RuntimeTransport`] 实现（如 `winc-aded` IPC 客户端）。
    #[must_use]
    pub fn with_transport(transport: Box<dyn RuntimeTransport>) -> Self {
        Self {
            transport: Some(transport),
            initialized: true,
        }
    }

    /// 尝试通过发现文件连接已运行的 `winc-aded` 守护进程。
    ///
    /// # Errors
    ///
    /// 发现文件缺失、非法或握手失败时返回 I/O 错误。
    pub fn connect_daemon(
        discovery_path: &std::path::Path,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let transport = IpcTransport::connect_from_discovery(discovery_path, wake)?;
        Ok(Self::with_transport(Box::new(transport)))
    }

    /// 在当前进程内运行时上启动内嵌回环 IPC 监听（供 `winc-ade dispatch` 直接连入）。
    ///
    /// 若当前客户端已连接到独立 `winc-aded` 守护进程或未绑定传输层，则返回 `InvalidInput` 错误。
    ///
    /// # Errors
    ///
    /// 非进程内模式、绑定端口失败或写入发现文件失败时返回 I/O 错误。
    pub fn start_embedded_ipc(
        &self,
        discovery_path: Option<std::path::PathBuf>,
    ) -> std::io::Result<EmbeddedIpcHandle> {
        let bridge = self
            .transport
            .as_ref()
            .and_then(|t| t.ipc_bridge())
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "embedded ipc requires an in-process runtime",
                )
            })?;
        EmbeddedIpcHandle::start(bridge, discovery_path)
    }

    /// 返回客户端是否已初始化。
    #[must_use]
    pub const fn is_initialized(&self) -> bool {
        self.initialized
    }

    /// 返回当前是否已绑定活跃传输层。
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.transport.is_some()
    }

    /// 向运行时投递一条命令。
    ///
    /// # Errors
    ///
    /// 未连接传输层或传输层已断开时返回 [`RuntimeError::Disconnected`]。
    pub fn send(&mut self, command: RuntimeCommand) -> Result<(), RuntimeError> {
        let Some(transport) = self.transport.as_mut() else {
            return Err(RuntimeError::Disconnected);
        };
        transport.send(command)
    }

    /// 拉取已排队的事件批次。
    pub fn drain_events(&mut self) -> Vec<RuntimeEvent> {
        self.transport
            .as_mut()
            .map_or_else(Vec::new, |t| t.drain_events())
    }

    /// 拉取当前只读快照。
    #[must_use]
    pub fn snapshot(&self) -> RuntimeSnapshot {
        self.transport.as_ref().map_or_else(
            || RuntimeSnapshot {
                initialized: self.initialized,
                ..Default::default()
            },
            |t| t.snapshot(),
        )
    }

    /// 优雅关闭运行时并等待状态落盘完成。
    pub fn shutdown(&mut self) {
        if let Some(transport) = self.transport.as_mut() {
            transport.shutdown();
        }
    }
}

/// 判断 `git` 远端 URL 是否指向本地文件系统（无需代理）。
pub(crate) fn is_local_git_remote(url: &str) -> bool {
    let u = url.trim();
    u.starts_with("file://")
        || u.starts_with('/')
        || u.starts_with("./")
        || u.starts_with("../")
        || (cfg!(windows)
            && matches!(
                u.as_bytes(),
                [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic()
            ))
}

/// 为会访问远端网络（且远端不是本地路径 / `file://`）的 `git` 命令应用 `Scope::Git` 代理策略。
pub(crate) fn apply_git_proxy_if_remote(
    command: &mut std::process::Command,
    repo_dir: &std::path::Path,
    remote_url_hint: Option<&str>,
) -> Result<(), String> {
    if let Some(url) = remote_url_hint {
        if is_local_git_remote(url) {
            return Ok(());
        }
        return winc_editor::proxy::apply_for_checked(command, winc_editor::proxy::Scope::Git);
    }
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .args(["remote", "get-url", "origin"])
        .output();
    if let Ok(o) = out
        && o.status.success()
        && is_local_git_remote(&String::from_utf8_lossy(&o.stdout))
    {
        return Ok(());
    }
    winc_editor::proxy::apply_for_checked(command, winc_editor::proxy::Scope::Git)
}

/// 判断 `git` 参数列表的首个子命令是否会访问远端网络（跳过前置 `-c <k=v>` 与选项参数）。
pub(crate) fn is_online_git_args(args: &[&str]) -> bool {
    let mut iter = args.iter().copied();
    while let Some(arg) = iter.next() {
        if arg == "-c" {
            iter.next();
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        return matches!(arg, "fetch" | "pull" | "push" | "clone" | "ls-remote");
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_client_initializes() {
        let client = RuntimeClient::new();
        assert!(client.is_initialized());
        assert!(!client.is_connected());
    }

    #[test]
    fn detects_online_git_subcommands() {
        assert!(is_online_git_args(&["clone", "https://example.com/a.git"]));
        assert!(is_online_git_args(&["-c", "core.hooksPath=/dev/null", "push", "origin", "main"]));
        assert!(is_online_git_args(&["fetch", "origin"]));
        assert!(is_online_git_args(&["pull", "--rebase", "origin", "main"]));
        assert!(is_online_git_args(&["ls-remote", "--heads", "origin"]));
        assert!(!is_online_git_args(&["status", "--porcelain"]));
        assert!(!is_online_git_args(&["remote", "get-url", "origin"]));
        assert!(!is_online_git_args(&["-c", "a=b", "rev-parse", "HEAD"]));
    }
}
