//! 进程内协调线程、多会话 `AgentProvider` 调度与 [`RuntimeTransport`] 传输抽象。
//!
//! [`RuntimeTransport`] 抽象了客户端与运行时后端之间的通信协议：默认使用进程内
//! [`InProcessTransport`]，也可通过 `winc-aded` 的 [`crate::ipc::IpcTransport`] 连接。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use winc_agent::{
    AgentProvider, Backend, Command as AgentCommand, DeltaKind, Event as AgentEvent, Item,
    ItemKind, TurnKey, TurnStatus,
};

use crate::bot_home::{self, BotHomePaths};
use crate::schedule::*;
use crate::store::{PersistedState, default_name, load_state, save_state};
use crate::types::{
    BotItemRecord, BotItemRequest, BotItemStatus, BotItemVerdict, DispatchRecord, DispatchRequest,
    DispatchStatus, InboxItem, InboxKind, InboxState, MAX_TRANSCRIPT_ITEMS,
    MAX_TRANSCRIPT_TEXT_BYTES, ProjectRecord, RuntimeCommand, RuntimeError, RuntimeEvent,
    RuntimeSnapshot, SessionRecord, SessionStatus, TranscriptEntry, TranscriptKind, WorktreeRecord,
};
use crate::worktree;

/// 运行时客户端与后台引擎（进程内或 `winc-aded` 守护进程）之间的传输抽象。
pub trait RuntimeTransport {
    /// 向运行时投递一条命令。
    ///
    /// # Errors
    ///
    /// 当传输通道已断开或已关闭时返回 [`RuntimeError::Disconnected`]。
    fn send(&mut self, command: RuntimeCommand) -> Result<(), RuntimeError>;

    /// 拉取已排队的事件批次。
    fn drain_events(&mut self) -> Vec<RuntimeEvent>;

    /// 获取当前最新只读快照（不阻塞等待协调线程处理完耗时命令）。
    fn snapshot(&self) -> RuntimeSnapshot;

    /// 请求优雅关闭运行时并等待后台线程落盘退出。
    fn shutdown(&mut self);

    /// 返回进程内运行时用于挂载内嵌回环 IPC 的桥接句柄（独立守护进程客户端返回 `None`）。
    fn ipc_bridge(&self) -> Option<InProcessIpcBridge> {
        None
    }
}

/// 进程内运行时向同进程内嵌 IPC 服务暴露的轻量桥接句柄。
pub struct InProcessIpcBridge {
    pub(crate) tx: Sender<InternalMsg>,
    pub(crate) snapshot: Arc<Mutex<RuntimeSnapshot>>,
    pub(crate) extra_event_txs: Arc<Mutex<Vec<Sender<RuntimeEvent>>>>,
}

impl InProcessIpcBridge {
    pub(crate) fn send(&self, command: RuntimeCommand) -> Result<(), RuntimeError> {
        self.tx
            .send(InternalMsg::Command(command))
            .map_err(|_| RuntimeError::Disconnected)
    }

    pub(crate) fn snapshot(&self) -> RuntimeSnapshot {
        self.snapshot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn subscribe(&self) -> Receiver<RuntimeEvent> {
        let (tx, rx) = mpsc::channel();
        if let Ok(mut list) = self.extra_event_txs.lock() {
            list.push(tx);
        }
        rx
    }
}

/// 创建 [`AgentProvider`] 实例的工厂接口，便于测试注入 Mock 提供商。
pub trait ProviderFactory: Send + Sync + 'static {
    /// 在指定工作目录启动对应后端的提供商连接。
    ///
    /// # Errors
    ///
    /// 启动进程或传输线程失败时返回 I/O 错误。
    fn connect(
        &self,
        backend: Backend,
        root: PathBuf,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> std::io::Result<Box<dyn AgentProvider>>;

    /// 在指定工作目录启动对应后端的提供商连接，并按后端隔离策略传递 `skip_permissions`。
    ///
    /// 默认忽略 `skip_permissions` 并委派给 [`Self::connect`]，以保持既有自定义工厂兼容。
    ///
    /// # Errors
    ///
    /// 启动进程或传输线程失败时返回 I/O 错误。
    fn connect_with_permissions(
        &self,
        backend: Backend,
        root: PathBuf,
        skip_permissions: bool,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> std::io::Result<Box<dyn AgentProvider>> {
        let _ = skip_permissions;
        self.connect(backend, root, wake)
    }
}

/// 返回默认 Agent 子进程复用的登录 shell 句柄（惰性初始化，不阻塞协调线程）。
fn default_agent_shell() -> winc_editor::shell::Shell {
    static SHELL: std::sync::OnceLock<winc_editor::shell::Shell> = std::sync::OnceLock::new();
    SHELL
        .get_or_init(winc_editor::shell::Shell::default)
        .clone()
}

/// 将代理策略与登录 shell 环境转换为 Agent 子进程 [`winc_agent::ResolvedEnv`]。
///
/// 与 `winc-app` 普通 Agent 会话一致：
/// - `Unavailable(err)` 直接返回 `NotConnected`，不静默回退直连；
/// - `Clear` 移除 [`winc_editor::proxy::PROXY_VARS`]；
/// - `Set(vars)` 先移除 [`winc_editor::proxy::ALL_PROXY_VARS`] 再写入 `vars`；
/// - `Inherit` 保留继承环境，并在父进程缺失时补充 `shell.proxy_vars_now()`。
fn build_agent_env_resolver(
    policy: winc_editor::proxy::ProxyPolicy,
    shell: winc_editor::shell::Shell,
) -> std::io::Result<impl FnOnce() -> winc_agent::ResolvedEnv + Send + 'static> {
    if let winc_editor::proxy::ProxyPolicy::Unavailable(err) = policy {
        return Err(std::io::Error::new(std::io::ErrorKind::NotConnected, err));
    }
    Ok(move || {
        shell.resolve();
        let (override_vars, remove_vars) = match policy {
            winc_editor::proxy::ProxyPolicy::Inherit => (Vec::new(), Vec::new()),
            winc_editor::proxy::ProxyPolicy::Clear => (
                Vec::new(),
                winc_editor::proxy::PROXY_VARS
                    .iter()
                    .map(std::ffi::OsString::from)
                    .collect(),
            ),
            winc_editor::proxy::ProxyPolicy::Set(vars) => (
                vars,
                winc_editor::proxy::ALL_PROXY_VARS
                    .iter()
                    .map(std::ffi::OsString::from)
                    .collect(),
            ),
            winc_editor::proxy::ProxyPolicy::Unavailable(_) => (Vec::new(), Vec::new()),
        };
        let vars = if override_vars.is_empty() && remove_vars.is_empty() {
            shell.proxy_vars_now().unwrap_or_default()
        } else {
            Vec::new()
        };
        winc_agent::ResolvedEnv {
            path: shell.path_now(),
            vars,
            override_vars,
            remove_vars,
        }
    })
}

/// 默认工厂：复用进程级代理管理器按 `Scope::Agent` 动态解析代理策略与登录 shell `PATH`，
/// 通过 [`Backend::connect_with_env`] 启动真实 Agent 后端（不重复建立 SSH 隧道或桥接）。
#[derive(Debug, Default)]
pub struct DefaultProviderFactory;

impl DefaultProviderFactory {
    fn connect_with_env_source(
        backend: Backend,
        root: PathBuf,
        executable: Option<PathBuf>,
        skip_permissions: bool,
        policy: winc_editor::proxy::ProxyPolicy,
        shell: winc_editor::shell::Shell,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> std::io::Result<Box<dyn AgentProvider>> {
        let effective_skip = backend == Backend::Antigravity && skip_permissions;
        let resolve_env = build_agent_env_resolver(policy, shell)?;
        backend.connect_with_env(
            root,
            true,
            executable,
            resolve_env,
            effective_skip,
            move || wake(),
        )
    }
}

impl ProviderFactory for DefaultProviderFactory {
    fn connect(
        &self,
        backend: Backend,
        root: PathBuf,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> std::io::Result<Box<dyn AgentProvider>> {
        self.connect_with_permissions(backend, root, false, wake)
    }

    fn connect_with_permissions(
        &self,
        backend: Backend,
        root: PathBuf,
        skip_permissions: bool,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> std::io::Result<Box<dyn AgentProvider>> {
        let policy = winc_editor::proxy::policy_for(winc_editor::proxy::Scope::Agent);
        Self::connect_with_env_source(
            backend,
            root,
            None,
            skip_permissions,
            policy,
            default_agent_shell(),
            wake,
        )
    }
}

/// 自动派工入口解析后的有效权限策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ResolvedDispatchPermissions {
    key: &'static str,
    mode: winc_agent::PermissionMode,
    skip_permissions: bool,
}

/// 仅在自动派工链路解析默认权限：
/// - 未显式指定时，默认为后端完全访问免交互（Antigravity 为 `skip`，其余后端为 `full`）。
/// - 显式指定 `ask` / `auto` / `full` / `skip` 时严格尊重，不提权。
/// - `skip_permissions` 始终按 `backend == Backend::Antigravity` 隔离。
fn resolve_dispatch_permissions(
    backend: Backend,
    raw: Option<&str>,
) -> Result<ResolvedDispatchPermissions, String> {
    use winc_agent::PermissionMode;

    match raw {
        None => Ok(if backend == Backend::Antigravity {
            ResolvedDispatchPermissions {
                key: "skip",
                mode: PermissionMode::FullAccess,
                skip_permissions: true,
            }
        } else {
            ResolvedDispatchPermissions {
                key: "full",
                mode: PermissionMode::FullAccess,
                skip_permissions: false,
            }
        }),
        Some(value) => match value.trim().to_ascii_lowercase().as_str() {
            "ask" => Ok(ResolvedDispatchPermissions {
                key: "ask",
                mode: PermissionMode::Ask,
                skip_permissions: false,
            }),
            "auto" => Ok(ResolvedDispatchPermissions {
                key: "auto",
                mode: PermissionMode::AutoReview,
                skip_permissions: false,
            }),
            "full" => Ok(ResolvedDispatchPermissions {
                key: "full",
                mode: PermissionMode::FullAccess,
                skip_permissions: false,
            }),
            "skip" => Ok(ResolvedDispatchPermissions {
                key: "skip",
                mode: PermissionMode::FullAccess,
                skip_permissions: backend == Backend::Antigravity,
            }),
            other => Err(format!(
                "invalid dispatch permissions '{other}': expected ask, auto, full, or skip"
            )),
        },
    }
}

/// 进程内运行时配置。
#[derive(Debug, Clone, Default)]
pub struct RuntimeConfig {
    /// `ade-state.json` 持久化路径；为 `None` 时仅在内存运行（测试常用）。
    pub state_path: Option<PathBuf>,
    /// 为 `true` 时由 GUI 宿主（`winc-app`）接管派工线程执行，运行时仅记录状态与广播事件。
    pub host_managed_dispatch: bool,
}

/// 协调线程内部消息。
// Command payloads cross this boundary by value; keep the existing message API.
#[allow(clippy::large_enum_variant)]
pub(crate) enum InternalMsg {
    Command(RuntimeCommand),
    ProviderWake(String),
}

/// 全局审批/提问句柄到具体会话和提供商局部句柄的映射。
#[derive(Debug, Clone)]
struct PendingRequestRef {
    session_id: String,
    provider_id: u64,
}

/// 单个运行中会话的连接状态。
struct SessionConn {
    provider: Box<dyn AgentProvider>,
    /// 该实时连接启动时是否实际启用了 Antigravity `skip_permissions`。
    skip_permissions: bool,
    /// 等待 `AgentEvent::Ready` 后再提交 `NewSession` / `Resume`，避免握手前被拒绝（-32000）。
    pending_new_session: bool,
    pending_open: bool,
    pending_resume_id: Option<String>,
    pending_brief: Option<PendingPrompt>,
}

#[derive(Default)]
struct PendingPrompt {
    text: String,
    model: Option<String>,
    effort: Option<String>,
    permissions: winc_agent::PermissionMode,
    plan_mode: bool,
}

/// 基于单一协调线程的进程内传输实现。
pub struct InProcessTransport {
    tx: Sender<InternalMsg>,
    events_rx: Receiver<RuntimeEvent>,
    extra_event_txs: Arc<Mutex<Vec<Sender<RuntimeEvent>>>>,
    snapshot: Arc<Mutex<RuntimeSnapshot>>,
    handle: Option<JoinHandle<()>>,
    stopped: bool,
}

impl InProcessTransport {
    /// 启动进程内协调线程。
    ///
    /// # Panics
    ///
    /// 当操作系统无法创建协调线程时 panic。
    pub fn start(
        config: RuntimeConfig,
        factory: Arc<dyn ProviderFactory>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let (events_tx, events_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<()>(0);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let snapshot = Arc::new(Mutex::new(RuntimeSnapshot::default()));
        let extra_event_txs: Arc<Mutex<Vec<Sender<RuntimeEvent>>>> =
            Arc::new(Mutex::new(Vec::new()));
        let snapshot_worker = Arc::clone(&snapshot);
        let extra_worker = Arc::clone(&extra_event_txs);
        let tx_worker = tx.clone();

        let handle = thread::Builder::new()
            .name("winc-ade-runtime".to_owned())
            .spawn(move || {
                let mut engine = Engine::new(
                    config,
                    factory,
                    tx_worker,
                    events_tx,
                    extra_worker,
                    snapshot_worker,
                    wake,
                );
                let _ = ready_tx.send(());
                engine.run(rx);
            })
            .expect("failed to spawn winc-ade-runtime thread");

        // 等待首份持久化状态快照发布完成后再返回，确保 UI 首帧即可恢复上次打开的项目与工作区。
        let _ = ready_rx.recv();

        Self {
            tx,
            events_rx,
            extra_event_txs,
            snapshot,
            handle: Some(handle),
            stopped: false,
        }
    }
}

impl RuntimeTransport for InProcessTransport {
    fn send(&mut self, command: RuntimeCommand) -> Result<(), RuntimeError> {
        if self.stopped {
            return Err(RuntimeError::Disconnected);
        }
        let is_shutdown = matches!(command, RuntimeCommand::Shutdown);
        self.tx
            .send(InternalMsg::Command(command))
            .map_err(|_| RuntimeError::Disconnected)?;
        if is_shutdown {
            self.stopped = true;
        }
        Ok(())
    }

    fn drain_events(&mut self) -> Vec<RuntimeEvent> {
        let mut out = Vec::new();
        while let Ok(event) = self.events_rx.try_recv() {
            out.push(event);
        }
        out
    }

    fn snapshot(&self) -> RuntimeSnapshot {
        self.snapshot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn shutdown(&mut self) {
        if !self.stopped {
            self.stopped = true;
            let _ = self.tx.send(InternalMsg::Command(RuntimeCommand::Shutdown));
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    fn ipc_bridge(&self) -> Option<InProcessIpcBridge> {
        Some(InProcessIpcBridge {
            tx: self.tx.clone(),
            snapshot: Arc::clone(&self.snapshot),
            extra_event_txs: Arc::clone(&self.extra_event_txs),
        })
    }
}

impl Drop for InProcessTransport {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 运行时协调引擎（仅在协调线程内部拥有可变状态）。
#[derive(Clone)]
struct PendingScheduleFinish {
    success: bool,
    code: Option<String>,
    summary: String,
}

struct Engine {
    config: RuntimeConfig,
    factory: Arc<dyn ProviderFactory>,
    self_tx: Sender<InternalMsg>,
    events_tx: Sender<RuntimeEvent>,
    extra_event_txs: Arc<Mutex<Vec<Sender<RuntimeEvent>>>>,
    snapshot: Arc<Mutex<RuntimeSnapshot>>,
    wake: Arc<dyn Fn() + Send + Sync>,
    state: PersistedState,
    conns: HashMap<String, SessionConn>,
    deferred_memory: std::collections::BTreeSet<String>,
    schedule_cache: BTreeMap<String, Vec<ScheduleRecord>>,
    schedule_next_check: Instant,
    pending_schedule_finishes: BTreeMap<String, PendingScheduleFinish>,
    pending_session_closes: BTreeSet<String>,
    worktrees: BTreeMap<PathBuf, Vec<WorktreeRecord>>,
    worktree_watches: BTreeMap<PathBuf, (PathBuf, Option<SystemTime>)>,
    transcripts: BTreeMap<String, Vec<TranscriptEntry>>,
    diff_report: Option<crate::types::DiffReport>,
    file_diff: Option<crate::types::FileDiff>,
    agent_quotas: Vec<crate::quota::AgentQuotaSnapshot>,
    approvals: HashMap<u64, PendingRequestRef>,
    elicitations: HashMap<u64, PendingRequestRef>,
    next_id: u64,
    dirty: bool,
}

impl Engine {
    fn new(
        config: RuntimeConfig,
        factory: Arc<dyn ProviderFactory>,
        self_tx: Sender<InternalMsg>,
        events_tx: Sender<RuntimeEvent>,
        extra_event_txs: Arc<Mutex<Vec<Sender<RuntimeEvent>>>>,
        snapshot: Arc<Mutex<RuntimeSnapshot>>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let mut startup_err = None;
        let mut state = match &config.state_path {
            Some(path) => match load_state(path) {
                Ok(loaded) => loaded,
                Err(err) => {
                    startup_err = Some(RuntimeError::Persistence(err));
                    PersistedState::default()
                }
            },
            None => PersistedState::default(),
        };
        let original_runs = state.schedule_runs.clone();
        let original_history = state.schedule_history.clone();
        normalize_projects_and_worktrees(&mut state);
        let next_id = next_id_from_state(&state);

        let now = now_secs();
        let interrupted: Vec<_> = state
            .schedule_history
            .iter()
            .filter(|r| r.status == ScheduleRunStatus::Running)
            .filter_map(|r| r.session_id.clone())
            .collect();
        let mut engine = Self {
            config,
            factory,
            self_tx,
            events_tx,
            extra_event_txs,
            snapshot,
            wake,
            state,
            conns: HashMap::new(),
            deferred_memory: Default::default(),
            schedule_cache: BTreeMap::new(),
            pending_schedule_finishes: BTreeMap::new(),
            pending_session_closes: BTreeSet::new(),
            schedule_next_check: Instant::now() + Duration::from_secs(15),
            worktrees: BTreeMap::new(),
            worktree_watches: BTreeMap::new(),
            transcripts: BTreeMap::new(),
            diff_report: None,
            file_diff: None,
            agent_quotas: Vec::new(),
            approvals: HashMap::new(),
            elicitations: HashMap::new(),
            next_id,
            dirty: false,
        };
        for session_id in interrupted {
            engine.finish_schedule(
                &session_id,
                false,
                Some("interrupted"),
                "进程重启中断".into(),
            );
        }
        engine.reload_schedules(now);
        engine.trim_schedule_history();
        if startup_err.is_none()
            && (engine.state.schedule_runs != original_runs
                || engine.state.schedule_history != original_history)
        {
            engine.persist();
        }
        engine.publish_snapshot();
        if let Some(err) = startup_err {
            engine.emit(RuntimeEvent::Error(err));
        }
        engine
    }

    fn run(&mut self, rx: Receiver<InternalMsg>) {
        let interval = Duration::from_secs(2);
        let mut next_check = Instant::now() + interval;
        loop {
            if Instant::now() >= self.schedule_next_check {
                self.poll_schedules(now_secs());
                self.schedule_next_check = Instant::now() + Duration::from_secs(15);
                if self.dirty {
                    self.dirty = false;
                    self.persist();
                }
            }
            if Instant::now() >= next_check {
                // 仅轮询 Git 登记目录，外部删除后工作区目录本身可能仍被占用。
                let changed: Vec<_> = self
                    .worktree_watches
                    .iter()
                    .filter(|(_, (dir, stamp))| registry_stamp(dir).is_ok_and(|now| &now != stamp))
                    .map(|(repo, _)| repo.clone())
                    .collect();
                for repo in changed {
                    self.refresh_worktrees(repo, true);
                }
                next_check = Instant::now() + interval;
            }
            let msg = match rx.recv_timeout(
                next_check
                    .min(self.schedule_next_check)
                    .saturating_duration_since(Instant::now()),
            ) {
                Ok(msg) => msg,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            match msg {
                InternalMsg::Command(RuntimeCommand::Shutdown) => {
                    self.shutdown_all();
                    break;
                }
                InternalMsg::Command(cmd) => {
                    self.handle_command(cmd);
                }
                InternalMsg::ProviderWake(session_id) => {
                    self.drain_session(&session_id);
                }
            }
            if self.dirty {
                self.dirty = false;
                self.persist();
            }
        }
        if self.dirty {
            self.dirty = false;
            self.persist();
        }
    }

    fn schedule_paths(&self, bot_id: &str) -> Option<BotHomePaths> {
        let bot = self.state.bots.iter().find(|b| b.id == bot_id)?;
        let root = bot_home::resolve_bots_root(self.state.ui.bots_root.as_deref());
        Some(BotHomePaths::from_record(&root, bot))
    }

    fn reload_bot_schedules_inner(&mut self, bot_id: &str, now: u64) {
        let Some(paths) = self.schedule_paths(bot_id) else {
            return;
        };
        let schedules = load_bot_schedules(&paths.home_dir);
        for schedule in &schedules {
            let run = self
                .state
                .schedule_runs
                .entry(schedule_run_key(bot_id, &schedule.id))
                .or_default();
            if !schedule.enabled {
                run.next_run_at = None;
            } else if run.next_run_at.is_none() {
                run.next_run_at = next_run_after(&schedule.expr, now);
            }
        }
        if self.schedule_cache.get(bot_id) != Some(&schedules) {
            self.schedule_cache.insert(bot_id.to_owned(), schedules);
            self.emit(RuntimeEvent::SchedulesChanged);
            self.mark_changed();
        }
    }

    fn reload_schedules(&mut self, now: u64) {
        let bots: Vec<_> = self.state.bots.iter().map(|b| b.id.clone()).collect();
        let previous_len = self.schedule_cache.len();
        self.schedule_cache.retain(|id, _| bots.contains(id));
        if self.schedule_cache.len() != previous_len {
            self.emit(RuntimeEvent::SchedulesChanged);
        }
        for id in bots {
            self.reload_bot_schedules_inner(&id, now);
        }
        self.mark_changed();
    }

    fn maintain(&mut self, id: &str, now: u64, manual: bool) {
        use crate::maintenance as m;
        use chrono::{Datelike, Local, Timelike};
        let manual = manual || self.deferred_memory.remove(id);
        let p = &self.state.ui.maintenance;
        if !manual && p.mode == 0 && !p.capacity && !p.clean {
            return;
        }
        let Some(bot) = self.state.bots.iter().find(|b| b.id == id) else {
            return;
        };
        if !bot.memory_enabled || p.excluded.iter().any(|v| v == id) {
            return;
        }
        let Some(paths) = self.schedule_paths(id) else {
            return;
        };
        if self
            .state
            .schedule_history
            .iter()
            .any(|r| r.bot_id == id && r.status == ScheduleRunStatus::Running)
            || self.state.sessions.iter().any(|s| {
                (m::same_workspace(&s.worktree_path, &paths.working_dir)
                    || bot.sessions.iter().any(|b| b.id == s.id))
                    && matches!(
                        s.status,
                        SessionStatus::Starting
                            | SessionStatus::Running
                            | SessionStatus::WaitingInput
                    )
            })
            || self.state.dispatches.iter().any(|d| {
                d.from_bot.as_deref() == Some(id)
                    && matches!(d.status, DispatchStatus::Running | DispatchStatus::Queued)
            })
        {
            if manual {
                self.deferred_memory.insert(id.to_owned());
            }
            return;
        }
        let home = &paths.home_dir;
        let Some(t) =
            chrono::DateTime::from_timestamp(now as i64, 0).map(|t| t.with_timezone(&Local))
        else {
            return;
        };
        let date = t.format("%Y%m%d");
        let after = (t.hour(), t.minute()) >= (p.hour.into(), p.minute.into());
        let runtime = home.join(".runtime");
        if p.clean && !manual && after && m::safe_dir(home) && !runtime.exists() {
            let _ = std::fs::create_dir(&runtime);
        }
        let log = runtime.join("cleanup");
        if !manual
            && p.clean
            && after
            && m::safe_dir(&runtime)
            && !log.is_symlink()
            && !std::fs::read_to_string(&log)
                .unwrap_or_default()
                .starts_with(&date.to_string())
        {
            let list = m::preview(home, id, p, &self.state.dispatches);
            let count = m::clean(home, id, p, &self.state.dispatches, &list);
            let _ = bot_home::atomic_write(&log, &format!("{date} 清理 {count}/{}", list.len()));
        }
        let scheduled = after
            && (p.mode == 1
                || p.mode == 2 && t.weekday().num_days_from_sunday() == u32::from(p.day));
        let capacity = p.capacity
            && paths
                .memory_md
                .symlink_metadata()
                .is_ok_and(|v| v.len() >= 20480);
        let archive = home.join("memory-history");
        if !manual
            && (!(scheduled || capacity)
                || archive.join(format!("{date}.done")).exists()
                || self.state.schedule_history.iter().any(|r| {
                    r.bot_id == id
                        && r.schedule_id.starts_with("@memory-")
                        && now.saturating_sub(r.started_at) < 300
                }))
        {
            return;
        }
        if !manual && !m::claim(home, &date.to_string(), now) {
            return;
        }
        let key = format!("{date}-{now}");
        let prompt = match m::prepare(home, &key) {
            Ok(prompt) => prompt,
            Err(err) => {
                if !manual {
                    let _ =
                        std::fs::remove_file(archive.join(format!("{date}-{}.lease", now / 900)));
                }
                let run = ScheduleRunRecord {
                    id: format!("sched-run-{}", self.alloc_id()),
                    bot_id: id.into(),
                    schedule_id: format!("@memory-{key}"),
                    schedule_title: "记忆梳理".into(),
                    trigger: if manual {
                        ScheduleTriggerKind::Manual
                    } else {
                        ScheduleTriggerKind::Scheduled
                    },
                    status: ScheduleRunStatus::Failed,
                    started_at: now,
                    finished_at: Some(now),
                    session_id: None,
                    summary: Some(format!("准备失败（{}），可重试", err.kind())),
                    error_code: Some("memory_prepare".into()),
                };
                self.state.schedule_history.push(run.clone());
                self.trim_schedule_history();
                if let Err(err) = self.try_persist() {
                    self.emit(RuntimeEvent::Error(RuntimeError::Persistence(err)));
                }
                self.emit(RuntimeEvent::ScheduleRunUpdated(run));
                self.mark_changed();
                return;
            }
        };
        self.execute_schedule(
            id,
            ScheduleRecord {
                id: format!("@memory-{key}"),
                title: "记忆梳理".into(),
                prompt,
                expr: String::new(),
                enabled: false,
                missed_policy: Default::default(),
            },
            if manual {
                ScheduleTriggerKind::Manual
            } else {
                ScheduleTriggerKind::Scheduled
            },
            now,
            None,
        );
    }
    fn poll_schedules(&mut self, now: u64) {
        let p = &self.state.ui.maintenance;
        if p.mode != 0 || p.capacity || p.clean || !self.deferred_memory.is_empty() {
            for id in self
                .state
                .bots
                .iter()
                .map(|b| b.id.clone())
                .collect::<Vec<_>>()
            {
                self.maintain(&id, now, false)
            }
        }
        self.reload_schedules(now);
        let mut pending = Vec::new();
        for (bot, schedules) in &self.schedule_cache {
            let (due, skipped) =
                select_due_schedules(bot, schedules, &self.state.schedule_runs, now);
            for (s, next) in skipped {
                if let Some(run) = self
                    .state
                    .schedule_runs
                    .get_mut(&schedule_run_key(bot, &s.id))
                {
                    run.next_run_at = Some(next);
                }
            }
            pending.extend(due.into_iter().map(|(s, next)| (bot.clone(), s, next)));
        }
        for (bot, schedule, next) in pending {
            self.execute_schedule(
                &bot,
                schedule,
                ScheduleTriggerKind::Scheduled,
                now,
                Some(next),
            );
        }
        self.mark_changed();
    }

    fn edit_schedule(&mut self, bot_id: &str, schedule_id: &str, delete: bool) {
        let Some(paths) = self.schedule_paths(bot_id) else {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(
                "Bot not found".into(),
            )));
            return;
        };
        let mut schedules = load_bot_schedules(&paths.home_dir);
        let Some(index) = schedules.iter().position(|s| s.id == schedule_id) else {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(
                "schedule not found".into(),
            )));
            return;
        };
        if delete {
            schedules.remove(index);
        } else {
            schedules[index].enabled = !schedules[index].enabled;
        }
        if let Err(err) = save_bot_schedules(&paths.home_dir, &schedules) {
            self.emit(RuntimeEvent::Error(RuntimeError::Persistence(
                err.to_string(),
            )));
            return;
        }
        let key = schedule_run_key(bot_id, schedule_id);
        if delete {
            self.state.schedule_runs.remove(&key);
        } else {
            let schedule = &schedules[index];
            self.state.schedule_runs.entry(key).or_default().next_run_at = if schedule.enabled {
                next_run_after(&schedule.expr, now_secs())
            } else {
                None
            };
        }
        self.schedule_cache.insert(bot_id.to_owned(), schedules);
        self.emit(RuntimeEvent::SchedulesChanged);
        self.mark_changed();
    }

    fn trim_schedule_history(&mut self) {
        while self.state.schedule_history.len() > MAX_SCHEDULE_HISTORY {
            let Some(index) = self
                .state
                .schedule_history
                .iter()
                .enumerate()
                .filter(|(_, r)| r.status != ScheduleRunStatus::Running)
                .min_by_key(|(_, r)| r.started_at)
                .map(|(i, _)| i)
            else {
                break;
            };
            self.state.schedule_history.remove(index);
        }
    }

    fn execute_schedule(
        &mut self,
        bot_id: &str,
        schedule: ScheduleRecord,
        trigger: ScheduleTriggerKind,
        now: u64,
        next_after_run: Option<u64>,
    ) {
        let Some(bot) = self.state.bots.iter().find(|b| b.id == bot_id).cloned() else {
            return;
        };
        let paths = self.schedule_paths(bot_id).expect("known Bot");
        let busy = self.state.schedule_history.iter().any(|r| {
            r.bot_id == bot_id
                && r.schedule_id == schedule.id
                && r.status == ScheduleRunStatus::Running
        });
        // No events or provider effects may escape until this tentative state is saved.
        let previous = self.state.clone();
        if !schedule.id.starts_with("@memory-") {
            let cursor = self
                .state
                .schedule_runs
                .entry(schedule_run_key(bot_id, &schedule.id))
                .or_default();
            if trigger == ScheduleTriggerKind::Scheduled && schedule.enabled {
                cursor.next_run_at = next_after_run;
            }
            cursor.last_run_at = Some(now);
            cursor.last_status = Some(if busy { "skipped_busy" } else { "running" }.into());
        }
        let mut run = ScheduleRunRecord {
            id: format!("sched-run-{}", self.alloc_id()),
            bot_id: bot_id.into(),
            schedule_id: schedule.id.clone(),
            schedule_title: schedule.title.clone(),
            trigger,
            status: ScheduleRunStatus::Running,
            started_at: now,
            finished_at: None,
            session_id: None,
            summary: None,
            error_code: None,
        };
        if busy {
            run.status = ScheduleRunStatus::SkippedBusy;
            run.finished_at = Some(now);
            run.summary = Some("上一次执行仍在进行中，已跳过本次触发".into());
            self.state.schedule_history.push(run.clone());
            self.trim_schedule_history();
            if let Err(err) = self.try_persist() {
                self.state = previous;
                self.dirty = true;
                self.emit(RuntimeEvent::Error(RuntimeError::Persistence(err)));
                return;
            }
            self.emit(RuntimeEvent::ScheduleRunUpdated(run));
            self.mark_changed();
            return;
        }
        // Persist the advanced cursor and active record before connecting to the provider.
        let session_id = format!("session-{}", self.alloc_id());
        run.session_id = Some(session_id.clone());
        self.state.sessions.push(SessionRecord {
            id: session_id.clone(),
            backend: bot.backend,
            provider_session_id: None,
            project_root: paths.working_dir.clone(),
            worktree_path: paths.working_dir.clone(),
            title: format!("[计划] {}", schedule.title),
            status: SessionStatus::Starting,
            active_turn: None,
            last_turn_status: None,
            last_error: None,
            pending_approvals: Vec::new(),
            pending_elicitations: Vec::new(),
            updated_at: now,
        });
        self.state.schedule_history.push(run.clone());
        self.trim_schedule_history();
        if let Err(err) = self.try_persist() {
            self.state = previous;
            self.dirty = true;
            self.emit(RuntimeEvent::Error(RuntimeError::Persistence(err)));
            return;
        }
        self.emit(RuntimeEvent::ScheduleRunUpdated(run));
        self.mark_changed();
        let context = bot_home::build_bot_context(
            &paths,
            &bot.system_prompt,
            Some(&schedule.title),
            bot.memory_enabled,
        )
        .unwrap_or_default();
        let brief = if context.trim().is_empty() {
            schedule.prompt
        } else {
            format!(
                "## Bot context\n{context}\n\n## 计划：{}\n{}",
                schedule.title, schedule.prompt
            )
        };
        match self.connect_provider(bot.backend, paths.working_dir, &session_id, false) {
            Ok(provider) => {
                self.conns.insert(
                    session_id.clone(),
                    SessionConn {
                        provider,
                        skip_permissions: false,
                        pending_new_session: true,
                        pending_open: true,
                        pending_resume_id: None,
                        pending_brief: Some(PendingPrompt {
                            text: brief,
                            ..Default::default()
                        }),
                    },
                );
                self.drain_session(&session_id);
            }
            Err(err) => {
                if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session_id) {
                    s.status = SessionStatus::Disconnected;
                    s.last_error = Some(err.to_string());
                }
                self.finish_schedule(
                    &session_id,
                    false,
                    Some("connect_failed"),
                    format!("连接失败：{err}"),
                );
            }
        }
        self.mark_changed();
    }

    fn finish_schedule(
        &mut self,
        session_id: &str,
        success: bool,
        code: Option<&str>,
        summary: String,
    ) -> bool {
        // Duplicate provider failures must not replace an already observed outcome.
        let pending = self.pending_schedule_finishes.get(session_id).cloned();
        let (success, code, summary) = match &pending {
            Some(outcome) => (
                outcome.success,
                outcome.code.as_deref(),
                outcome.summary.clone(),
            ),
            None => (success, code, summary),
        };
        let mut success = success;
        let mut summary = summary;
        if success
            && pending.is_none()
            && let Some(run) = self.state.schedule_history.iter().find(|r| {
                r.status == ScheduleRunStatus::Running
                    && r.session_id.as_deref() == Some(session_id)
            })
            && let Some(key) = run.schedule_id.strip_prefix("@memory-")
            && let Some(paths) = self.schedule_paths(&run.bot_id)
        {
            match crate::maintenance::complete(&paths.home_dir, key) {
                Ok(()) => {
                    let date = key.split('-').next().unwrap_or_default();
                    let _ = bot_home::atomic_write(
                        &paths.home_dir.join(format!("memory-history/{date}.done")),
                        key,
                    );
                }
                Err(e) => {
                    success = false;
                    summary = format!("梳理未发布：{e}");
                }
            }
        }
        // Roll back all terminal changes together; the outcome is retained for retry.
        let previous = self.state.clone();
        let Some(run) = self.state.schedule_history.iter_mut().find(|r| {
            r.status == ScheduleRunStatus::Running && r.session_id.as_deref() == Some(session_id)
        }) else {
            return false;
        };
        // A scheduled run owns its provider. Persistence retries need only the
        // outcome, never the process or its MCP children.
        self.conns.remove(session_id);
        self.approvals.retain(|_, req| req.session_id != session_id);
        self.elicitations
            .retain(|_, req| req.session_id != session_id);
        self.state.inbox.retain(|item| {
            item.session_id != session_id
                || !matches!(
                    item.kind,
                    InboxKind::ApprovalPending | InboxKind::ElicitationPending
                )
        });
        run.status = if success {
            ScheduleRunStatus::Succeeded
        } else {
            ScheduleRunStatus::Failed
        };
        run.finished_at = Some(now_secs());
        run.summary = Some(cap_text(&summary));
        run.error_code = code.map(str::to_owned);
        let updated = run.clone();
        if let Some(session) = self.state.sessions.iter_mut().find(|s| s.id == session_id) {
            session.updated_at = now_secs();
            session.active_turn = None;
            session.pending_approvals.clear();
            session.pending_elicitations.clear();
            session.status = SessionStatus::Idle;
            if code == Some("interrupted")
                || session.last_turn_status != Some(TurnStatus::Interrupted)
            {
                session.last_turn_status = Some(if success {
                    TurnStatus::Completed
                } else {
                    TurnStatus::Failed
                });
            }
            if !success {
                session.last_error = Some(summary.clone());
                if !matches!(code, Some("turn_failed" | "interrupted")) {
                    session.status = SessionStatus::Disconnected;
                }
            }
        }
        // A deleted definition must not be resurrected by a late provider event.
        if let Some(cursor) = self
            .state
            .schedule_runs
            .get_mut(&schedule_run_key(&updated.bot_id, &updated.schedule_id))
        {
            cursor.last_status = Some(updated.status.as_key().into());
        }
        self.push_inbox(
            if success {
                InboxKind::TurnCompleted
            } else {
                InboxKind::TurnFailed
            },
            session_id,
            format!("[计划] {}", updated.schedule_title),
            summary.clone(),
            None,
        );
        self.trim_schedule_history();
        if let Err(err) = self.try_persist() {
            self.state = previous;
            self.pending_schedule_finishes
                .entry(session_id.to_owned())
                .or_insert(PendingScheduleFinish {
                    success,
                    code: code.map(str::to_owned),
                    summary,
                });
            self.dirty = true;
            self.emit(RuntimeEvent::Error(RuntimeError::Persistence(err)));
            return true;
        }
        self.pending_schedule_finishes.remove(session_id);
        self.emit(RuntimeEvent::ScheduleRunUpdated(updated));
        self.mark_changed();
        true
    }

    fn refresh_worktrees(&mut self, repo: PathBuf, background: bool) {
        let registry = winc_editor::git::git_common_dir(&repo).map(|dir| dir.join("worktrees"));
        if background && registry.is_none() {
            return;
        }
        // 先取时间戳再读 Git，避免漏掉查询期间发生的增删。
        let watch = registry.and_then(|dir| registry_stamp(&dir).ok().map(|stamp| (dir, stamp)));
        match worktree::list_worktrees(&repo) {
            Ok(list) => {
                if let Some(watch) = watch {
                    self.worktree_watches.insert(repo.clone(), watch);
                }
                if background && self.worktrees.get(&repo) == Some(&list) {
                    return;
                }
                self.worktrees.insert(repo.clone(), list.clone());
                self.publish_snapshot();
                self.emit(RuntimeEvent::WorktreesUpdated {
                    repo,
                    worktrees: list,
                });
                self.emit(RuntimeEvent::StateChanged);
            }
            Err(err) if !background => self.emit(RuntimeEvent::Error(RuntimeError::Git(err))),
            Err(_) => {} // 保留上次成功的快照及时间戳，下次重试。
        }
    }

    fn shutdown_all(&mut self) {
        let running: Vec<_> = self
            .state
            .schedule_history
            .iter()
            .filter(|r| r.status == ScheduleRunStatus::Running)
            .filter_map(|r| r.session_id.clone())
            .collect();
        for id in running {
            self.finish_schedule(&id, false, Some("shutdown"), "运行时关闭中断".into());
        }
        self.conns.clear();
        for session in &mut self.state.sessions {
            session.status = SessionStatus::Idle;
            session.active_turn = None;
            session.pending_approvals.clear();
            session.pending_elicitations.clear();
        }
        self.approvals.clear();
        self.elicitations.clear();
        self.publish_snapshot();
        self.persist();
    }

    fn handle_command(&mut self, cmd: RuntimeCommand) {
        match cmd {
            RuntimeCommand::ReloadSchedules => {
                self.reload_schedules(now_secs());
                self.emit(RuntimeEvent::SchedulesChanged);
                self.mark_changed();
            }
            RuntimeCommand::RunScheduleNow {
                bot_id,
                schedule_id,
            } => {
                if schedule_id == "@memory" {
                    self.maintain(&bot_id, now_secs(), true);
                    return;
                }
                if self.schedule_paths(&bot_id).is_some() {
                    self.reload_bot_schedules_inner(&bot_id, now_secs());
                    let schedule = self.schedule_cache[&bot_id]
                        .iter()
                        .find(|s| s.id == schedule_id)
                        .cloned();
                    if let Some(schedule) = schedule {
                        self.execute_schedule(
                            &bot_id,
                            schedule,
                            ScheduleTriggerKind::Manual,
                            now_secs(),
                            None,
                        );
                    } else {
                        self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(
                            "schedule not found".into(),
                        )));
                    }
                } else {
                    self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(
                        "Bot not found".into(),
                    )));
                }
            }
            RuntimeCommand::ToggleScheduleEnabled {
                bot_id,
                schedule_id,
            } => self.edit_schedule(&bot_id, &schedule_id, false),
            RuntimeCommand::DeleteSchedule {
                bot_id,
                schedule_id,
            } => self.edit_schedule(&bot_id, &schedule_id, true),
            RuntimeCommand::Ping => {
                self.emit(RuntimeEvent::Pong);
            }
            RuntimeCommand::AddProject { root, name } => {
                self.add_project(root, name);
            }
            RuntimeCommand::ListWorktrees { repo } => self.refresh_worktrees(repo, false),
            RuntimeCommand::CreateWorktree {
                repo,
                branch,
                base_ref,
                create_branch,
                root_override,
                copy_ignored,
            } => match worktree::create_worktree(
                &repo,
                &branch,
                base_ref.as_deref(),
                create_branch,
                root_override.as_deref(),
                &copy_ignored,
            ) {
                Ok(_) => self.refresh_worktrees(repo, false),
                Err(err) => self.emit(RuntimeEvent::Error(RuntimeError::Git(err))),
            },
            RuntimeCommand::CheckWorktree { repo, path } => {
                match worktree::check_worktree(&repo, &path) {
                    Ok(summary) => self.emit(RuntimeEvent::WorktreeChecked {
                        repo,
                        path,
                        summary,
                    }),
                    Err(err) => self.emit(RuntimeEvent::Error(RuntimeError::Git(err))),
                }
            }
            RuntimeCommand::RemoveWorktree { repo, path, force } => {
                match worktree::remove_worktree(&repo, &path, force) {
                    Ok(()) => self.refresh_worktrees(repo, false),
                    Err(err) => self.emit(RuntimeEvent::Error(RuntimeError::Git(err))),
                }
            }
            RuntimeCommand::StartSession {
                backend,
                project_root,
                worktree_path,
                title,
            } => {
                self.start_session(backend, project_root, worktree_path, title);
            }
            RuntimeCommand::ResumeSession { session_id } => {
                self.resume_session(&session_id);
            }
            RuntimeCommand::SelectSession { session_id } => {
                if let Some(id) = &session_id
                    && !self.state.sessions.iter().any(|s| &s.id == id)
                {
                    self.emit(RuntimeEvent::Error(RuntimeError::SessionNotFound(
                        id.clone(),
                    )));
                    return;
                }
                self.state.active_session = session_id;
                self.mark_changed();
            }
            RuntimeCommand::SendPrompt {
                session_id,
                text,
                model,
                effort,
                permissions,
                plan_mode,
            } => {
                self.send_prompt(&session_id, text, model, effort, permissions, plan_mode);
            }
            RuntimeCommand::StopTurn { session_id } => {
                self.stop_turn(&session_id);
            }
            RuntimeCommand::RespondApproval {
                approval_id,
                decision,
            } => {
                self.respond_approval(approval_id, decision);
            }
            RuntimeCommand::RespondElicitation {
                elicitation_id,
                response,
            } => {
                self.respond_elicitation(elicitation_id, response);
            }
            RuntimeCommand::CloseSession { session_id } => {
                self.close_session(&session_id);
            }
            RuntimeCommand::MarkInboxRead { id } => {
                self.set_inbox_state(&id, InboxState::Read);
            }
            RuntimeCommand::ArchiveInboxItem { id } => {
                self.set_inbox_state(&id, InboxState::Archived);
            }
            RuntimeCommand::LoadDiffFiles { root, base_ref } => {
                // 切换工作树时清空旧工作树的单文件 patch，保证右侧栏严格同步当前工作树。
                if self
                    .file_diff
                    .as_ref()
                    .is_some_and(|d| !same_path(&d.root, &root))
                {
                    self.file_diff = None;
                }
                match worktree::list_diff_files(&root, base_ref.as_deref()) {
                    Ok(report) => {
                        self.diff_report = Some(report.clone());
                        self.publish_snapshot();
                        self.emit(RuntimeEvent::DiffReportUpdated(report));
                        self.emit(RuntimeEvent::StateChanged);
                    }
                    Err(err) => self.emit(RuntimeEvent::Error(RuntimeError::Git(err))),
                }
            }
            RuntimeCommand::LoadFileDiff {
                root,
                path,
                base_ref,
            } => match worktree::file_diff(&root, &path, base_ref.as_deref()) {
                Ok(diff) => {
                    self.file_diff = Some(diff.clone());
                    self.publish_snapshot();
                    self.emit(RuntimeEvent::FileDiffUpdated(diff));
                    self.emit(RuntimeEvent::StateChanged);
                }
                Err(err) => self.emit(RuntimeEvent::Error(RuntimeError::Git(err))),
            },
            RuntimeCommand::SetVisibleWorktrees { repo, paths } => {
                self.state.visible_worktrees.insert(repo, paths);
                self.mark_changed();
            }
            RuntimeCommand::SetProjectBackend { repo, backend } => {
                let canonical = worktree::resolve_repo_root(&repo);
                if let Some(proj) = self
                    .state
                    .projects
                    .iter_mut()
                    .find(|p| same_path(&p.root, &canonical) || same_path(&p.root, &repo))
                {
                    if proj.backend != backend {
                        proj.backend = backend;
                        self.mark_changed();
                    }
                } else {
                    self.emit(RuntimeEvent::Error(RuntimeError::ProjectNotFound(repo)));
                }
            }
            RuntimeCommand::SaveUiPreferences(prefs) => {
                self.state.ui = prefs;
                self.dirty = true;
                self.publish_snapshot();
            }
            RuntimeCommand::SaveAgentTabs(tabs) => {
                self.state.agent_tabs = tabs;
                self.dirty = true;
                self.publish_snapshot();
            }
            RuntimeCommand::SaveBots(bots) => {
                self.state.bots = bots;
                self.dirty = true;
                self.publish_snapshot();
            }
            RuntimeCommand::CreateBot(req) => {
                self.create_bot(req);
            }
            RuntimeCommand::UpdateBot(req) => {
                self.update_bot(req);
            }
            RuntimeCommand::DispatchTask(req) => {
                self.dispatch_task(req);
            }
            RuntimeCommand::UpdateDispatchStatus {
                dispatch_id,
                status,
                summary,
                provider_session_id,
                error_code,
                retry_at,
            } => {
                self.update_dispatch_status(
                    &dispatch_id,
                    status,
                    summary,
                    provider_session_id,
                    error_code,
                    retry_at,
                );
            }
            RuntimeCommand::ReportAgentQuotas(quotas) => {
                merge_agent_quotas(&mut self.agent_quotas, quotas);
            }
            RuntimeCommand::CreateBotItem(req) => {
                self.create_bot_item(req);
            }
            RuntimeCommand::ReassignBotItem {
                id,
                to_bot,
                note,
                expected_version,
            } => {
                self.reassign_bot_item(&id, &to_bot, note, expected_version);
            }
            RuntimeCommand::CompleteBotItem {
                id,
                verdict,
                note,
                expected_version,
            } => {
                self.complete_bot_item(&id, verdict, note, expected_version);
            }
            RuntimeCommand::Shutdown => {
                self.shutdown_all();
            }
        }
    }

    fn add_project(&mut self, root: PathBuf, name: Option<String>) {
        let now = now_secs();
        let canonical_root = worktree::resolve_repo_root(&root);
        let is_linked_wt = !same_path(&canonical_root, &root);

        let display_name = name
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_name(&canonical_root));

        if let Some(existing) = self
            .state
            .projects
            .iter_mut()
            .find(|p| same_path(&p.root, &canonical_root))
        {
            if is_linked_wt {
                existing.last_opened_at = now;
            } else {
                existing.name = display_name;
                existing.last_opened_at = now;
            }
        } else {
            self.state.projects.push(ProjectRecord {
                root: canonical_root.clone(),
                name: display_name,
                last_opened_at: now,
                color: None,
                backend: None,
            });
        }

        // 记录打开的工作区并严格保持原有插入顺序。
        let vis = self
            .state
            .visible_worktrees
            .entry(canonical_root.clone())
            .or_default();
        if !vis.iter().any(|p| same_path(p, &root)) {
            vis.push(root.clone());
        }
        self.state.ui.selected_project = Some(canonical_root);
        self.state.ui.selected_worktree = Some(root);
        self.mark_changed();
    }

    fn quota_exhausted_retry_at(
        &self,
        backend: Backend,
        model: Option<&str>,
        now: u64,
    ) -> Option<String> {
        let snap = self.agent_quotas.iter().find(|q| q.backend == backend)?;
        crate::quota::exhausted_retry_at(snap, model, now)
    }

    fn dispatch_task(&mut self, req: DispatchRequest) {
        let branch = req.branch.trim().to_owned();
        let brief = req.brief.trim().to_owned();
        if branch.is_empty() || brief.is_empty() {
            self.emit(RuntimeEvent::Error(RuntimeError::Provider(
                "dispatch requires non-empty branch and brief".to_owned(),
            )));
            return;
        }
        if branch.contains("..") || branch.contains('\\') || branch.starts_with('/') {
            self.emit(RuntimeEvent::Error(RuntimeError::Provider(format!(
                "invalid dispatch branch: {branch}"
            ))));
            return;
        }

        // 派工强制使用默认配置客户端（目标工作区默认 > 来源 Bot 默认 > 全局默认），禁止自行切换与 fallback。
        if !req.fallback_backends.is_empty() {
            self.emit(RuntimeEvent::Error(RuntimeError::Provider(
                "dispatch does not allow fallback backends; only the configured default client is permitted".to_owned(),
            )));
            return;
        }
        let default_backend = resolve_dispatch_backend(
            &self.state.projects,
            &self.state.bots,
            &req.repo,
            req.from_bot.as_deref(),
        );
        if let Some(requested) = req.backend
            && requested != default_backend
        {
            self.emit(RuntimeEvent::Error(RuntimeError::Provider(format!(
                "dispatch client '{}' is not allowed; must use configured default client '{}'",
                requested.key(),
                default_backend.key()
            ))));
            return;
        }
        let selected_backend = default_backend;
        let requested_backend: Option<Backend> = None;
        let fallback_reason: Option<String> = None;
        let remaining_fallbacks: Vec<Backend> = Vec::new();
        let now = now_secs();
        if let Some(retry_at) =
            self.quota_exhausted_retry_at(selected_backend, req.model.as_deref(), now)
        {
            let fields = vec![
                (
                    "error",
                    winc_config::Json::String("quota_exceeded".to_owned()),
                ),
                (
                    "backend",
                    winc_config::Json::String(selected_backend.key().to_owned()),
                ),
                ("retryAt", winc_config::Json::String(retry_at)),
            ];
            let err_json = winc_config::Json::object(fields).write(0);
            self.emit(RuntimeEvent::Error(RuntimeError::Provider(err_json)));
            return;
        }

        let resolved_permissions =
            match resolve_dispatch_permissions(selected_backend, req.permissions.as_deref()) {
                Ok(perms) => perms,
                Err(err) => {
                    self.emit(RuntimeEvent::Error(RuntimeError::Provider(err)));
                    return;
                }
            };

        let base_ref = req
            .base_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let worktree_path = match req.worktree_path.clone() {
            Some(p) if p.exists() => p,
            // 未传 --base 时保持兼容，默认基于主仓 HEAD 创建。
            _ => match worktree::create_worktree(
                &req.repo,
                &branch,
                base_ref.as_deref(),
                true,
                None,
                &[],
            ) {
                Ok(created) => created.path,
                Err(err) => {
                    self.emit(RuntimeEvent::Error(RuntimeError::Git(err)));
                    return;
                }
            },
        };

        let canonical_repo = worktree::resolve_repo_root(&req.repo);
        self.add_project(canonical_repo.clone(), None);
        let vis = self
            .state
            .visible_worktrees
            .entry(canonical_repo.clone())
            .or_default();
        if !vis.iter().any(|p| same_path(p, &worktree_path)) {
            vis.push(worktree_path.clone());
        }

        let dispatch_id = format!("dispatch-{}", self.alloc_id());
        let session_id = format!("session-{}", self.alloc_id());
        let now = now_secs();
        let label_prefix = req
            .from_bot
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("派工");
        let title = format!("[{label_prefix}] {branch}");

        let mut session = SessionRecord {
            id: session_id.clone(),
            backend: selected_backend,
            provider_session_id: None,
            project_root: canonical_repo.clone(),
            worktree_path: worktree_path.clone(),
            title,
            status: SessionStatus::Starting,
            active_turn: None,
            last_turn_status: None,
            last_error: None,
            pending_approvals: Vec::new(),
            pending_elicitations: Vec::new(),
            updated_at: now,
        };

        let mut status = DispatchStatus::Running;
        let mut summary: Option<String> = None;
        let host_managed = self.config.host_managed_dispatch;
        if host_managed {
            // 宿主托管：由 GUI 在目标工作树创建真实线程，运行时不启动影子 provider。
        } else {
            match self.connect_provider(
                selected_backend,
                worktree_path.clone(),
                &session_id,
                resolved_permissions.skip_permissions,
            ) {
                Ok(provider) => {
                    // 握手完成（Ready）后才提交 NewSession，SessionOpened 后再发送 brief。
                    self.conns.insert(
                        session_id.clone(),
                        SessionConn {
                            provider,
                            skip_permissions: selected_backend == Backend::Antigravity
                                && resolved_permissions.skip_permissions,
                            pending_new_session: true,
                            pending_open: true,
                            pending_resume_id: None,
                            pending_brief: Some(PendingPrompt {
                                text: brief.clone(),
                                permissions: resolved_permissions.mode,
                                ..Default::default()
                            }),
                        },
                    );
                }
                Err(err) => {
                    session.status = SessionStatus::Disconnected;
                    session.last_error = Some(err.to_string());
                    status = DispatchStatus::Failed;
                    summary = Some(format!("连接失败：{err}"));
                }
            }
        }

        let record = DispatchRecord {
            id: dispatch_id,
            repo: canonical_repo,
            branch,
            base_ref,
            worktree: worktree_path,
            backend: selected_backend,
            brief,
            from_bot: req.from_bot,
            model: req.model,
            effort: req.effort,
            permissions: Some(resolved_permissions.key.to_owned()),
            fallback_backends: remaining_fallbacks,
            session_id: session_id.clone(),
            status,
            summary,
            error_code: None,
            retry_at: None,
            requested_backend,
            fallback_reason,
            created_at: now,
            updated_at: now,
        };
        if !host_managed {
            self.state.sessions.push(session);
            self.state.active_session = Some(session_id.clone());
        }
        self.state.dispatches.insert(0, record.clone());
        self.mark_changed();
        if status == DispatchStatus::Failed {
            self.push_inbox(
                InboxKind::TurnFailed,
                &session_id,
                format!("派工失败：{}", record.branch),
                record.summary.clone().unwrap_or_default(),
                None,
            );
        }
        self.emit(RuntimeEvent::TaskDispatched(record));
        self.drain_session(&session_id);
    }

    fn update_dispatch_status(
        &mut self,
        dispatch_id: &str,
        status: DispatchStatus,
        summary: Option<String>,
        provider_session_id: Option<String>,
        error_code: Option<String>,
        retry_at: Option<String>,
    ) {
        let host_managed = self.config.host_managed_dispatch;
        let Some(d) = self
            .state
            .dispatches
            .iter_mut()
            .find(|d| d.id == dispatch_id)
        else {
            self.emit(RuntimeEvent::Error(RuntimeError::Provider(format!(
                "dispatch not found: {dispatch_id}"
            ))));
            return;
        };
        let was_terminal = matches!(d.status, DispatchStatus::Completed | DispatchStatus::Failed);
        let previous = d.status;
        d.status = status;
        if summary.is_some() {
            d.summary = summary;
        }
        if error_code.is_some() {
            d.error_code = error_code;
        }
        if retry_at.is_some() {
            d.retry_at = retry_at;
        }
        if host_managed && let Some(pid) = provider_session_id.filter(|p| !p.trim().is_empty()) {
            d.session_id = pid;
        }
        d.updated_at = now_secs();
        let updated = d.clone();
        if !(was_terminal && previous == status) {
            let from = updated.from_bot.as_deref().unwrap_or("Bot");
            match status {
                DispatchStatus::Completed => self.push_inbox(
                    InboxKind::TurnCompleted,
                    &updated.session_id,
                    format!("已完成：{}", updated.branch),
                    updated.summary.clone().unwrap_or_else(|| {
                        format!(
                            "派工 {}（来自 {from}）已完成，分支 {}",
                            updated.id, updated.branch
                        )
                    }),
                    None,
                ),
                DispatchStatus::Failed => self.push_inbox(
                    InboxKind::TurnFailed,
                    &updated.session_id,
                    format!("派工失败：{}", updated.branch),
                    updated
                        .summary
                        .clone()
                        .unwrap_or_else(|| format!("派工 {}（来自 {from}）失败", updated.id)),
                    None,
                ),
                DispatchStatus::Queued | DispatchStatus::Running => {}
            }
        }
        self.mark_changed();
        self.emit(RuntimeEvent::DispatchUpdated(updated));
    }

    fn start_session(
        &mut self,
        backend: Backend,
        project_root: PathBuf,
        worktree_path: PathBuf,
        title: Option<String>,
    ) {
        self.add_project(worktree_path.clone(), None);
        let session_id = format!("session-{}", self.alloc_id());
        let now = now_secs();
        let display_title = title
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{} session", backend.name()));

        let mut record = SessionRecord {
            id: session_id.clone(),
            backend,
            provider_session_id: None,
            project_root,
            worktree_path: worktree_path.clone(),
            title: display_title,
            status: SessionStatus::Starting,
            active_turn: None,
            last_turn_status: None,
            last_error: None,
            pending_approvals: Vec::new(),
            pending_elicitations: Vec::new(),
            updated_at: now,
        };

        match self.connect_provider(backend, worktree_path, &session_id, false) {
            Ok(provider) => {
                self.conns.insert(
                    session_id.clone(),
                    SessionConn {
                        provider,
                        skip_permissions: false,
                        pending_new_session: true,
                        pending_open: true,
                        pending_resume_id: None,
                        pending_brief: None,
                    },
                );
                self.state.sessions.push(record);
                self.state.active_session = Some(session_id.clone());
                self.mark_changed();
                self.drain_session(&session_id);
            }
            Err(err) => {
                record.status = SessionStatus::Disconnected;
                record.last_error = Some(err.to_string());
                self.state.sessions.push(record);
                self.state.active_session = Some(session_id);
                self.mark_changed();
                self.emit(RuntimeEvent::Error(RuntimeError::Provider(err.to_string())));
            }
        }
    }

    fn resume_session(&mut self, session_id: &str) {
        self.resume_with_prompt(session_id, None);
    }

    fn resume_with_prompt(&mut self, session_id: &str, prompt: Option<PendingPrompt>) {
        if self.pending_schedule_finishes.contains_key(session_id) {
            self.emit(RuntimeEvent::Error(RuntimeError::Provider(
                "Schedule result pending persistence".into(),
            )));
            return;
        }
        let Some((backend, worktree_path, provider_session_id)) = self
            .state
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map(|s| {
                (
                    s.backend,
                    s.worktree_path.clone(),
                    s.provider_session_id.clone(),
                )
            })
        else {
            self.emit(RuntimeEvent::Error(RuntimeError::SessionNotFound(
                session_id.to_owned(),
            )));
            return;
        };

        if self.conns.contains_key(session_id) {
            self.state.active_session = Some(session_id.to_owned());
            self.mark_changed();
            return;
        }

        let skip_permissions = self.resume_skip_permissions(session_id, backend, prompt.as_ref());
        let effective_skip = backend == Backend::Antigravity && skip_permissions;
        match self.connect_provider(backend, worktree_path, session_id, effective_skip) {
            Ok(provider) => {
                // Resume / NewSession 均在 Ready 之后提交。
                self.conns.insert(
                    session_id.to_owned(),
                    SessionConn {
                        provider,
                        skip_permissions: effective_skip,
                        pending_new_session: true,
                        pending_open: true,
                        pending_resume_id: provider_session_id,
                        pending_brief: prompt,
                    },
                );
                if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session_id) {
                    s.status = SessionStatus::Starting;
                    s.last_error = None;
                    s.updated_at = now_secs();
                }
                self.state.active_session = Some(session_id.to_owned());
                self.mark_changed();
                self.drain_session(session_id);
            }
            Err(err) => {
                if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session_id) {
                    s.status = SessionStatus::Disconnected;
                    s.last_error = Some(err.to_string());
                    s.updated_at = now_secs();
                }
                self.mark_changed();
                self.emit(RuntimeEvent::Error(RuntimeError::Provider(err.to_string())));
            }
        }
    }

    fn schedule_binding(&self, session_id: &str) -> Option<(PathBuf, PathBuf)> {
        self.state.schedule_history.iter()
            .find(|run| run.session_id.as_deref() == Some(session_id))
            .and_then(|run| self.state.bots.iter().find(|bot| bot.id == run.bot_id))
            .and_then(|bot| {
                let project = bot.workspace_dir.clone()?;
                let root = bot_home::resolve_bots_root(self.state.ui.bots_root.as_deref());
                Some((project, BotHomePaths::from_record(&root, bot).home_dir))
            })
    }

    fn send_prompt(
        &mut self,
        session_id: &str,
        text: String,
        model: Option<String>,
        effort: Option<String>,
        permissions: winc_agent::PermissionMode,
        plan_mode: bool,
    ) {
        let Some((
            backend,
            worktree_path,
            provider_session_id,
            status,
            has_active_turn,
            has_pending_input,
        )) = self
            .state
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map(|s| {
                (
                    s.backend,
                    s.worktree_path.clone(),
                    s.provider_session_id.clone(),
                    s.status,
                    s.active_turn.is_some(),
                    !s.pending_approvals.is_empty() || !s.pending_elicitations.is_empty(),
                )
            })
        else {
            self.emit(RuntimeEvent::Error(RuntimeError::SessionNotFound(
                session_id.to_owned(),
            )));
            return;
        };
        let Some(provider_session_id) = provider_session_id else {
            self.emit(RuntimeEvent::Error(RuntimeError::SessionNotFound(
                session_id.to_owned(),
            )));
            return;
        };

        if !self.conns.contains_key(session_id) && status == SessionStatus::Idle {
            self.resume_with_prompt(
                session_id,
                Some(PendingPrompt {
                    text,
                    model,
                    effort,
                    permissions,
                    plan_mode,
                }),
            );
            return;
        }
        if let Some(conn) = self.conns.get(session_id)
            && conn.skip_permissions
            && permissions != winc_agent::PermissionMode::FullAccess
        {
            let conn_idle = !conn.pending_new_session
                && !conn.pending_open
                && conn.pending_resume_id.is_none()
                && conn.pending_brief.is_none();
            let session_idle = matches!(status, SessionStatus::Ready | SessionStatus::Idle)
                && !has_active_turn
                && !has_pending_input
                && conn_idle
                && !self.pending_schedule_finishes.contains_key(session_id)
                && !self.approvals.values().any(|r| r.session_id == session_id)
                && !self
                    .elicitations
                    .values()
                    .any(|r| r.session_id == session_id);
            if !session_idle {
                self.emit(RuntimeEvent::Error(RuntimeError::Provider(format!(
                    "session {session_id} is busy on a skip-permissions connection; refusing {permissions:?} prompt"
                ))));
                return;
            }
            match self.connect_provider(backend, worktree_path, session_id, false) {
                Ok(provider) => {
                    // 先建立受限连接并替换旧的 skip 连接，待 Ready 后以 Resume 保留上下文再续发。
                    self.conns.insert(
                        session_id.to_owned(),
                        SessionConn {
                            provider,
                            skip_permissions: false,
                            pending_new_session: true,
                            pending_open: true,
                            pending_resume_id: Some(provider_session_id),
                            pending_brief: Some(PendingPrompt {
                                text,
                                model,
                                effort,
                                permissions,
                                plan_mode,
                            }),
                        },
                    );
                    if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session_id) {
                        s.status = SessionStatus::Starting;
                        s.last_error = None;
                        s.updated_at = now_secs();
                    }
                    self.state.active_session = Some(session_id.to_owned());
                    self.mark_changed();
                    self.drain_session(session_id);
                }
                Err(err) => {
                    let reason = format!(
                        "failed to switch session {session_id} to restricted permissions ({permissions:?}): {err}"
                    );
                    if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session_id) {
                        s.last_error = Some(reason.clone());
                        s.updated_at = now_secs();
                    }
                    self.mark_changed();
                    self.emit(RuntimeEvent::Error(RuntimeError::Provider(reason)));
                }
            }
            return;
        }
        let workspace_binding = self.schedule_binding(session_id);
        let Some(conn) = self.conns.get_mut(session_id) else {
            self.emit(RuntimeEvent::Error(RuntimeError::Provider(format!(
                "session {session_id} is not connected"
            ))));
            return;
        };

        let cmd = AgentCommand::Send {
            session: provider_session_id,
            text: text.clone(),
            context: None,
            workspace_binding,
            images: Vec::new(),
            model,
            effort,
            permissions,
            plan_mode,
        };
        if let Err(err) = conn.provider.submit(cmd) {
            self.finish_schedule(
                session_id,
                false,
                Some("send_failed"),
                format!("下发失败：{err:?}"),
            );
            self.mark_changed();
            self.emit(RuntimeEvent::Error(RuntimeError::Provider(format!(
                "{err:?}"
            ))));
            return;
        }
        let user_id = format!("user-{}", self.alloc_id());
        self.push_transcript_entry(
            session_id,
            TranscriptEntry {
                id: user_id,
                kind: TranscriptKind::User,
                text: cap_text(&text),
                output: String::new(),
                done: true,
                files: Vec::new(),
            },
        );
        if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session_id) {
            s.status = SessionStatus::Running;
            s.updated_at = now_secs();
        }
        self.mark_changed();
        self.drain_session(session_id);
    }

    fn stop_turn(&mut self, session_id: &str) {
        let Some((provider_session_id, active_turn)) = self
            .state
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map(|s| (s.provider_session_id.clone(), s.active_turn.clone()))
        else {
            self.emit(RuntimeEvent::Error(RuntimeError::SessionNotFound(
                session_id.to_owned(),
            )));
            return;
        };
        let (Some(session), Some(turn)) = (provider_session_id, active_turn) else {
            return;
        };
        if let Some(conn) = self.conns.get_mut(session_id) {
            let _ = conn
                .provider
                .submit(AgentCommand::Stop(TurnKey { session, turn }));
        }
        self.drain_session(session_id);
    }

    fn respond_approval(&mut self, approval_id: u64, decision: winc_agent::ApprovalDecision) {
        let Some(target) = self.approvals.remove(&approval_id) else {
            self.emit(RuntimeEvent::Error(RuntimeError::ApprovalNotFound(
                approval_id,
            )));
            return;
        };
        if let Some(conn) = self.conns.get_mut(&target.session_id) {
            let _ = conn.provider.submit(AgentCommand::Approve {
                approval: target.provider_id,
                decision,
            });
        }
        self.resolve_pending_approval(&target.session_id, approval_id);
        self.drain_session(&target.session_id);
    }

    fn respond_elicitation(
        &mut self,
        elicitation_id: u64,
        response: winc_agent::ElicitationResponse,
    ) {
        let Some(target) = self.elicitations.remove(&elicitation_id) else {
            self.emit(RuntimeEvent::Error(RuntimeError::ElicitationNotFound(
                elicitation_id,
            )));
            return;
        };
        if let Some(conn) = self.conns.get_mut(&target.session_id) {
            let _ = conn.provider.submit(AgentCommand::AnswerElicitation {
                elicitation: target.provider_id,
                response,
            });
        }
        self.resolve_pending_elicitation(&target.session_id, elicitation_id);
        self.drain_session(&target.session_id);
    }

    fn close_session(&mut self, session_id: &str) {
        self.conns.remove(session_id);
        self.approvals.retain(|_, v| v.session_id != session_id);
        self.elicitations.retain(|_, v| v.session_id != session_id);
        self.transcripts.remove(session_id);
        self.finish_schedule(
            session_id,
            false,
            Some("session_closed"),
            "计划会话已关闭".into(),
        );
        if self.pending_schedule_finishes.contains_key(session_id) {
            self.pending_session_closes.insert(session_id.to_owned());
            return;
        }
        self.pending_session_closes.remove(session_id);
        self.state.inbox.retain(|i| i.session_id != session_id);

        let Some(pos) = self.state.sessions.iter().position(|s| s.id == session_id) else {
            self.emit(RuntimeEvent::Error(RuntimeError::SessionNotFound(
                session_id.to_owned(),
            )));
            return;
        };
        let removed = self.state.sessions.remove(pos);
        if self.state.active_session.as_deref() == Some(session_id) {
            self.state.active_session = self
                .state
                .sessions
                .iter()
                .find(|s| s.worktree_path == removed.worktree_path)
                .or_else(|| self.state.sessions.first())
                .map(|s| s.id.clone());
        }
        self.mark_changed();
    }

    fn set_inbox_state(&mut self, id: &str, state: InboxState) {
        if let Some(item) = self.state.inbox.iter_mut().find(|i| i.id == id)
            && item.state != state
        {
            item.state = state;
            self.mark_changed();
        }
    }

    fn resume_skip_permissions(
        &self,
        session_id: &str,
        backend: Backend,
        prompt: Option<&PendingPrompt>,
    ) -> bool {
        if prompt.is_some_and(|p| p.permissions != winc_agent::PermissionMode::FullAccess) {
            return false;
        }
        let Some(dispatch) = self
            .state
            .dispatches
            .iter()
            .find(|d| d.session_id == session_id)
        else {
            return false;
        };
        // 旧记录未持久化 permissions（None）时保持普通连接，不在恢复时自动提权。
        let Some(raw) = dispatch.permissions.as_deref() else {
            return false;
        };
        resolve_dispatch_permissions(backend, Some(raw)).is_ok_and(|perms| perms.skip_permissions)
    }

    fn connect_provider(
        &self,
        backend: Backend,
        worktree_path: PathBuf,
        session_id: &str,
        skip_permissions: bool,
    ) -> std::io::Result<Box<dyn AgentProvider>> {
        let tx = self.self_tx.clone();
        let sid = session_id.to_owned();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let _ = tx.send(InternalMsg::ProviderWake(sid.clone()));
        });
        let effective_skip = backend == Backend::Antigravity && skip_permissions;
        self.factory
            .connect_with_permissions(backend, worktree_path, effective_skip, wake)
    }

    fn drain_session(&mut self, session_id: &str) {
        let events = match self.conns.get_mut(session_id) {
            Some(conn) => conn.provider.drain(),
            None => return,
        };
        if events.is_empty() {
            return;
        }
        let mut changed = false;
        for event in events {
            changed |= self.apply_agent_event(session_id, event);
            if !self.conns.contains_key(session_id) {
                break;
            }
        }
        if changed {
            self.mark_changed();
        }
    }

    fn apply_agent_event(&mut self, session_id: &str, event: AgentEvent) -> bool {
        let now = now_secs();
        match event {
            AgentEvent::Ready { .. } => {
                let mut changed = false;
                if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session_id)
                    && s.status == SessionStatus::Starting
                {
                    s.status = SessionStatus::Ready;
                    s.updated_at = now;
                    changed = true;
                }
                let binding = self.schedule_binding(session_id);
                let submit_result = match self.conns.get_mut(session_id) {
                    Some(conn) if conn.pending_new_session => {
                        conn.pending_new_session = false;
                        let cmd = match conn.pending_resume_id.clone() {
                            Some(pid) => AgentCommand::Resume(pid),
                            None => binding.map_or(AgentCommand::NewSession, |(project, home)| {
                                AgentCommand::NewBotSession(project, home)
                            }),
                        };
                        Some(conn.provider.submit(cmd))
                    }
                    _ => None,
                };
                if let Some(Err(err)) = submit_result {
                    let reason = format!("{err:?}");
                    if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session_id) {
                        s.status = SessionStatus::Disconnected;
                        s.last_error = Some(reason.clone());
                        s.updated_at = now;
                    }
                    self.conns.remove(session_id);
                    self.fail_dispatch_for_session(session_id, format!("启动失败：{reason}"));
                    self.emit(RuntimeEvent::Error(RuntimeError::Provider(reason)));
                    changed = true;
                }
                changed
            }
            AgentEvent::SessionOpened(_, info, turns, _) => {
                let pending_brief = if let Some(conn) = self.conns.get_mut(session_id) {
                    conn.pending_open = false;
                    conn.pending_resume_id = None;
                    conn.pending_brief.take()
                } else {
                    None
                };
                if !turns.is_empty() {
                    let list = self.transcripts.entry(session_id.to_owned()).or_default();
                    if list.is_empty() {
                        for turn in turns {
                            for item in turn.items {
                                upsert_transcript_item(list, item, true);
                            }
                        }
                    }
                }
                if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session_id) {
                    s.provider_session_id = Some(info.id.clone());
                    if !s.title.starts_with("[计划] ") && !info.title.trim().is_empty() {
                        s.title = info.title;
                    }
                    s.status = SessionStatus::Ready;
                    s.last_error = None;
                    s.updated_at = now;
                }
                if let Some(brief) = pending_brief {
                    self.send_prompt(
                        session_id,
                        brief.text,
                        brief.model,
                        brief.effort,
                        brief.permissions,
                        brief.plan_mode,
                    );
                }
                true
            }
            AgentEvent::SessionTitle(_, title) => {
                if let Some(title) = title.filter(|t| !t.trim().is_empty())
                    && let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session_id)
                {
                    if !s.title.starts_with("[计划] ") {
                        s.title = title;
                    }
                    s.updated_at = now;
                    return true;
                }
                false
            }
            AgentEvent::TurnStarted(_, key) => {
                if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session_id) {
                    s.active_turn = Some(key.turn);
                    s.status = SessionStatus::Running;
                    s.updated_at = now;
                    return true;
                }
                false
            }
            AgentEvent::TurnEnded(key, status) => {
                let title = if let Some(s) =
                    self.state.sessions.iter_mut().find(|s| s.id == session_id)
                {
                    if s.active_turn.as_deref() == Some(key.turn.as_str()) {
                        s.active_turn = None;
                    }
                    s.last_turn_status = Some(status);
                    s.status =
                        if s.pending_approvals.is_empty() && s.pending_elicitations.is_empty() {
                            SessionStatus::Ready
                        } else {
                            SessionStatus::WaitingInput
                        };
                    s.updated_at = now;
                    s.title.clone()
                } else {
                    session_id.to_owned()
                };
                let dispatch_update = self
                    .state
                    .dispatches
                    .iter_mut()
                    .find(|d| d.session_id == session_id)
                    .map(|d| {
                        d.status = match status {
                            TurnStatus::Completed => DispatchStatus::Completed,
                            TurnStatus::Failed | TurnStatus::Interrupted => DispatchStatus::Failed,
                            TurnStatus::Running => DispatchStatus::Running,
                        };
                        d.summary = Some(match status {
                            TurnStatus::Completed => {
                                format!("分支 {} 已完成（turn {}）", d.branch, key.turn)
                            }
                            TurnStatus::Failed | TurnStatus::Interrupted => {
                                format!("分支 {} 执行失败：{status:?}", d.branch)
                            }
                            TurnStatus::Running => d.summary.clone().unwrap_or_default(),
                        });
                        d.updated_at = now;
                        d.clone()
                    });
                let schedule_session = self
                    .state
                    .schedule_history
                    .iter()
                    .any(|r| r.session_id.as_deref() == Some(session_id));
                match status {
                    TurnStatus::Completed => {
                        self.finish_schedule(session_id, true, None, format!("{title} 已完成"));
                    }
                    TurnStatus::Failed | TurnStatus::Interrupted => {
                        self.finish_schedule(
                            session_id,
                            false,
                            Some(if status == TurnStatus::Interrupted {
                                "interrupted"
                            } else {
                                "turn_failed"
                            }),
                            format!("{title} 执行失败：{status:?}"),
                        );
                    }
                    TurnStatus::Running => {}
                }
                if !schedule_session {
                    match status {
                        TurnStatus::Completed => {
                            let detail = dispatch_update
                                .as_ref()
                                .map(|d| {
                                    let from = d.from_bot.as_deref().unwrap_or("Bot");
                                    format!(
                                        "派工 {}（来自 {}）已完成，分支 {}",
                                        d.id, from, d.branch
                                    )
                                })
                                .unwrap_or_else(|| format!("Turn {} 已完成", key.turn));
                            self.push_inbox(
                                InboxKind::TurnCompleted,
                                session_id,
                                format!("已完成：{title}"),
                                detail,
                                None,
                            );
                        }
                        TurnStatus::Failed | TurnStatus::Interrupted => {
                            let detail = dispatch_update
                                .as_ref()
                                .map(|d| {
                                    let from = d.from_bot.as_deref().unwrap_or("Bot");
                                    format!("派工 {}（来自 {}）失败：{status:?}", d.id, from)
                                })
                                .unwrap_or_else(|| format!("Turn {} 状态：{status:?}", key.turn));
                            self.push_inbox(
                                InboxKind::TurnFailed,
                                session_id,
                                format!("执行失败：{title}"),
                                detail,
                                None,
                            );
                        }
                        TurnStatus::Running => {}
                    }
                }
                if let Some(updated) = dispatch_update {
                    self.emit(RuntimeEvent::DispatchUpdated(updated));
                }
                true
            }
            AgentEvent::Approval(approval) => {
                let summary = approval
                    .command
                    .as_ref()
                    .and_then(|c| c.command.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(approval.details);
                // File review details may arrive after the original request.
                if let Some((&id, _)) = self
                    .approvals
                    .iter()
                    .find(|(_, req)| req.session_id == session_id && req.provider_id == approval.id)
                {
                    if let Some(item) = self.state.inbox.iter_mut().find(|item| {
                        item.kind == InboxKind::ApprovalPending && item.request_id == Some(id)
                    }) {
                        item.summary = summary;
                    }
                    return true;
                }
                let global_id = self.alloc_id();
                self.approvals.insert(
                    global_id,
                    PendingRequestRef {
                        session_id: session_id.to_owned(),
                        provider_id: approval.id,
                    },
                );
                if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session_id) {
                    s.pending_approvals.push(global_id);
                    s.status = SessionStatus::WaitingInput;
                    s.updated_at = now;
                }
                self.push_inbox(
                    InboxKind::ApprovalPending,
                    session_id,
                    "需要审批",
                    summary,
                    Some(global_id),
                );
                true
            }
            AgentEvent::ApprovalResolved(provider_id)
            | AgentEvent::ApprovalExpired(provider_id) => {
                let global_id = self
                    .approvals
                    .iter()
                    .find(|(_, v)| v.session_id == session_id && v.provider_id == provider_id)
                    .map(|(&k, _)| k);
                if let Some(id) = global_id {
                    self.approvals.remove(&id);
                    self.resolve_pending_approval(session_id, id);
                    return true;
                }
                false
            }
            AgentEvent::Elicitation(elicitation) => {
                let global_id = self.alloc_id();
                self.elicitations.insert(
                    global_id,
                    PendingRequestRef {
                        session_id: session_id.to_owned(),
                        provider_id: elicitation.id,
                    },
                );
                if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session_id) {
                    s.pending_elicitations.push(global_id);
                    s.status = SessionStatus::WaitingInput;
                    s.updated_at = now;
                }
                self.push_inbox(
                    InboxKind::ElicitationPending,
                    session_id,
                    "等待补充信息",
                    elicitation.message,
                    Some(global_id),
                );
                true
            }
            AgentEvent::ElicitationResolved(provider_id)
            | AgentEvent::ElicitationExpired(provider_id) => {
                let global_id = self
                    .elicitations
                    .iter()
                    .find(|(_, v)| v.session_id == session_id && v.provider_id == provider_id)
                    .map(|(&k, _)| k);
                if let Some(id) = global_id {
                    self.elicitations.remove(&id);
                    self.resolve_pending_elicitation(session_id, id);
                    return true;
                }
                false
            }
            AgentEvent::Disconnected(failure) => {
                self.conns.remove(session_id);
                if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session_id) {
                    s.status = SessionStatus::Disconnected;
                    s.active_turn = None;
                    s.last_error = Some(format!("{failure:?}"));
                    s.updated_at = now;
                }
                // 连接断开时，未完结的派工一律标记失败。
                self.fail_dispatch_for_session(session_id, format!("连接断开：{failure:?}"));
                true
            }
            AgentEvent::Item(_, item, done) => {
                let list = self.transcripts.entry(session_id.to_owned()).or_default();
                upsert_transcript_item(list, item, done);
                true
            }
            AgentEvent::Delta(_, item_id, delta_kind, chunk) => {
                let list = self.transcripts.entry(session_id.to_owned()).or_default();
                let target_kind = match delta_kind {
                    DeltaKind::Message => TranscriptKind::Message,
                    DeltaKind::Commentary => TranscriptKind::Commentary,
                    DeltaKind::Plan => TranscriptKind::Commentary,
                    DeltaKind::Output => TranscriptKind::Command,
                };
                if let Some(entry) = list.iter_mut().find(|e| e.id == item_id) {
                    if delta_kind == DeltaKind::Output {
                        append_capped(&mut entry.output, &chunk);
                    } else {
                        append_capped(&mut entry.text, &chunk);
                    }
                } else {
                    let (text, output) = if delta_kind == DeltaKind::Output {
                        (String::new(), cap_text(&chunk))
                    } else {
                        (cap_text(&chunk), String::new())
                    };
                    list.push(TranscriptEntry {
                        id: item_id,
                        kind: target_kind,
                        text,
                        output,
                        done: false,
                        files: Vec::new(),
                    });
                    trim_transcript(list);
                }
                true
            }
            AgentEvent::Files(_, item_id, files, patch) => {
                let mapped: Vec<String> = files
                    .into_iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                let list = self.transcripts.entry(session_id.to_owned()).or_default();
                if let Some(entry) = list.iter_mut().find(|e| e.id == item_id) {
                    entry.files = mapped;
                    if !patch.is_empty() {
                        entry.output = cap_text(&patch);
                    }
                } else {
                    list.push(TranscriptEntry {
                        id: item_id,
                        kind: TranscriptKind::FileChange,
                        text: "File changes".to_owned(),
                        output: cap_text(&patch),
                        done: false,
                        files: mapped,
                    });
                    trim_transcript(list);
                }
                true
            }
            AgentEvent::RequestFailed(_, failure) => {
                let in_flight = self
                    .conns
                    .get(session_id)
                    .is_some_and(|c| c.pending_open || c.pending_brief.is_some())
                    || self
                        .state
                        .sessions
                        .iter()
                        .any(|s| s.id == session_id && s.active_turn.is_some());
                let mut changed = false;
                if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session_id) {
                    s.last_error = Some(format!("{failure:?}"));
                    s.updated_at = now;
                    changed = true;
                }
                if in_flight
                    || self.state.schedule_history.iter().any(|r| {
                        r.status == ScheduleRunStatus::Running
                            && r.session_id.as_deref() == Some(session_id)
                    })
                {
                    if let Some(conn) = self.conns.get_mut(session_id) {
                        conn.pending_brief = None;
                    }
                    changed |= self
                        .fail_dispatch_for_session(session_id, format!("请求失败：{failure:?}"));
                }
                changed
            }
            _ => false,
        }
    }

    /// 将该会话关联的未完结派工标记为失败，写入 Inbox 并广播；返回是否有派工被更新。
    fn fail_dispatch_for_session(&mut self, session_id: &str, reason: String) -> bool {
        let schedule_changed =
            self.finish_schedule(session_id, false, Some("provider_failed"), reason.clone());
        let now = now_secs();
        let Some(updated) = self
            .state
            .dispatches
            .iter_mut()
            .find(|d| {
                d.session_id == session_id
                    && matches!(d.status, DispatchStatus::Queued | DispatchStatus::Running)
            })
            .map(|d| {
                d.status = DispatchStatus::Failed;
                d.summary = Some(reason.clone());
                d.updated_at = now;
                d.clone()
            })
        else {
            return schedule_changed;
        };
        self.push_inbox(
            InboxKind::TurnFailed,
            session_id,
            format!("派工失败：{}", updated.branch),
            reason,
            None,
        );
        self.emit(RuntimeEvent::DispatchUpdated(updated));
        true
    }

    fn resolve_pending_approval(&mut self, session_id: &str, approval_id: u64) {
        let connected = self.conns.contains_key(session_id);
        if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session_id) {
            s.pending_approvals.retain(|&id| id != approval_id);
            Self::refresh_session_wait_status(s, connected);
            s.updated_at = now_secs();
        }
        self.state.inbox.retain(|item| {
            !(item.kind == InboxKind::ApprovalPending && item.request_id == Some(approval_id))
        });
        self.mark_changed();
    }

    fn resolve_pending_elicitation(&mut self, session_id: &str, elicitation_id: u64) {
        let connected = self.conns.contains_key(session_id);
        if let Some(s) = self.state.sessions.iter_mut().find(|s| s.id == session_id) {
            s.pending_elicitations.retain(|&id| id != elicitation_id);
            Self::refresh_session_wait_status(s, connected);
            s.updated_at = now_secs();
        }
        self.state.inbox.retain(|item| {
            !(item.kind == InboxKind::ElicitationPending && item.request_id == Some(elicitation_id))
        });
        self.mark_changed();
    }

    fn refresh_session_wait_status(session: &mut SessionRecord, connected: bool) {
        if session.status == SessionStatus::WaitingInput
            && session.pending_approvals.is_empty()
            && session.pending_elicitations.is_empty()
        {
            session.status = if session.active_turn.is_some() {
                SessionStatus::Running
            } else if connected {
                SessionStatus::Ready
            } else {
                SessionStatus::Idle
            };
        }
    }

    fn push_inbox(
        &mut self,
        kind: InboxKind,
        session_id: &str,
        title: impl Into<String>,
        summary: impl Into<String>,
        request_id: Option<u64>,
    ) {
        let id = format!("inbox-{}", self.alloc_id());
        self.state.inbox.insert(
            0,
            InboxItem {
                id,
                kind,
                session_id: session_id.to_owned(),
                title: title.into(),
                summary: summary.into(),
                request_id,
                state: InboxState::Unread,
                created_at: now_secs(),
            },
        );
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn mark_changed(&mut self) {
        self.dirty = true;
        self.publish_snapshot();
        self.emit(RuntimeEvent::StateChanged);
    }

    fn push_transcript_entry(&mut self, session_id: &str, entry: TranscriptEntry) {
        let list = self.transcripts.entry(session_id.to_owned()).or_default();
        list.push(entry);
        trim_transcript(list);
    }

    fn create_bot_item(&mut self, req: BotItemRequest) {
        if req.kind == crate::BotItemKind::Merge {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(
                "merge requires completed review".into(),
            )));
            return;
        }
        let from_bot = req.from_bot.trim().to_owned();
        let to_bot = req.to_bot.trim().to_owned();
        let title = req.title.trim().to_owned();
        if from_bot.is_empty() {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(
                "item from_bot must not be empty".to_owned(),
            )));
            return;
        }
        if to_bot.is_empty() {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(
                "item to_bot must not be empty".to_owned(),
            )));
            return;
        }
        if title.is_empty() {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(
                "item title must not be empty".to_owned(),
            )));
            return;
        }
        let id = format!("item-{}", self.alloc_id());
        let now = now_secs();
        let rec = BotItemRecord {
            id: id.clone(),
            from_bot: from_bot.clone(),
            to_bot: to_bot.clone(),
            worktree: req.worktree,
            branch: req
                .branch
                .map(|b| b.trim().to_owned())
                .filter(|b| !b.is_empty()),
            kind: req.kind,
            status: BotItemStatus::Open,
            title: title.clone(),
            verdict: None,
            note: req.note,
            version: 1,
            created_at: now,
            updated_at: now,
        };
        self.state.items.insert(0, rec.clone());
        self.push_inbox(
            InboxKind::BotItem,
            &format!("item:{id}"),
            format!("[{}] {} -> {}", rec.kind.as_key(), from_bot, to_bot),
            title,
            None,
        );
        self.persist();
        self.publish_snapshot();
        self.emit(RuntimeEvent::StateChanged);
        self.emit(RuntimeEvent::BotItemUpdated(rec));
    }

    fn create_bot(&mut self, req: crate::types::BotCreateRequest) {
        let name = req.name.trim().to_owned();
        if name.is_empty() {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(
                "bot name cannot be empty".to_owned(),
            )));
            return;
        }
        if let Some(dir) = &req.workspace_dir
            && let Err(msg) = validate_bot_workspace_dir(dir)
        {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(msg)));
            return;
        }
        let next_num = self
            .state
            .bots
            .iter()
            .filter_map(|b| b.id.strip_prefix("bot-")?.parse::<u64>().ok())
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let id = format!("bot-{next_num}");
        let rec = crate::types::BotRecord {
            id,
            name,
            avatar: req
                .avatar
                .map(|a| a.trim().to_owned())
                .filter(|a| !a.is_empty()),
            color: req.color,
            backend: req.backend,
            workspace_dir: req.workspace_dir,
            system_prompt: req.system_prompt,
            memory_enabled: req.memory_enabled,
            sessions: Vec::new(),
            created_at: now_secs(),
        };
        let bots_root = crate::bot_home::resolve_bots_root(self.state.ui.bots_root.as_deref());
        if let Err(err) = crate::bot_home::ensure_bot_home(&bots_root, &rec) {
            self.emit(RuntimeEvent::Error(RuntimeError::Persistence(format!(
                "failed to create bot home: {err}"
            ))));
            return;
        }
        self.state.bots.push(rec.clone());
        self.persist();
        self.publish_snapshot();
        self.emit(RuntimeEvent::StateChanged);
        self.emit(RuntimeEvent::BotUpdated(rec));
    }

    fn update_bot(&mut self, req: crate::types::BotUpdateRequest) {
        if let Err(msg) = validate_bot_id(&req.id) {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(msg)));
            return;
        }
        let Some(idx) = self.state.bots.iter().position(|b| b.id == req.id) else {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(format!(
                "bot not found: {}",
                req.id
            ))));
            return;
        };
        let mut updated = self.state.bots[idx].clone();
        if let Some(raw_name) = req.name {
            let trimmed = raw_name.trim().to_owned();
            if trimmed.is_empty() {
                self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(
                    "bot name cannot be empty".to_owned(),
                )));
                return;
            }
            updated.name = trimmed;
        }
        if let Some(backend) = req.backend {
            updated.backend = backend;
        }
        if let Some(ws_opt) = req.workspace_dir {
            if let Some(dir) = &ws_opt
                && let Err(msg) = validate_bot_workspace_dir(dir)
            {
                self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(msg)));
                return;
            }
            updated.workspace_dir = ws_opt;
        }
        if let Some(prompt) = req.system_prompt {
            updated.system_prompt = prompt;
        }
        if let Some(avatar_opt) = req.avatar {
            updated.avatar = avatar_opt
                .map(|a| a.trim().to_owned())
                .filter(|a| !a.is_empty());
        }
        if let Some(color_opt) = req.color {
            updated.color = color_opt;
        }
        if let Some(mem) = req.memory_enabled {
            updated.memory_enabled = mem;
        }
        let bots_root = crate::bot_home::resolve_bots_root(self.state.ui.bots_root.as_deref());
        if let Err(err) = crate::bot_home::ensure_bot_home(&bots_root, &updated) {
            self.emit(RuntimeEvent::Error(RuntimeError::Persistence(format!(
                "failed to sync bot home: {err}"
            ))));
            return;
        }
        self.state.bots[idx] = updated.clone();
        self.persist();
        self.publish_snapshot();
        self.emit(RuntimeEvent::StateChanged);
        self.emit(RuntimeEvent::BotUpdated(updated));
    }
}

pub(crate) fn validate_bot_id(id: &str) -> Result<(), String> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Err("bot id cannot be empty".to_owned());
    }
    if trimmed != id {
        return Err(format!(
            "invalid bot id '{id}': leading/trailing whitespace"
        ));
    }
    if trimmed == "." || trimmed == ".." || trimmed.contains("..") {
        return Err(format!("invalid bot id '{id}': path traversal not allowed"));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!(
            "invalid bot id '{id}': only ASCII alphanumeric, '-', and '_' are allowed"
        ));
    }
    Ok(())
}

pub(crate) fn validate_bot_workspace_dir(dir: &std::path::Path) -> Result<(), String> {
    if dir.as_os_str().is_empty() {
        return Err("workspace directory cannot be empty".to_owned());
    }
    for comp in dir.components() {
        if matches!(comp, std::path::Component::ParentDir) {
            return Err(format!(
                "invalid workspace directory '{}': '..' path traversal not allowed",
                dir.display()
            ));
        }
    }
    Ok(())
}

impl Engine {
    fn reassign_bot_item(
        &mut self,
        id: &str,
        to_bot: &str,
        note: Option<String>,
        expected_version: u64,
    ) {
        let to_bot = to_bot.trim();
        if to_bot.is_empty() {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(
                "item to_bot must not be empty".to_owned(),
            )));
            return;
        }
        let Some(pos) = self.state.items.iter().position(|it| it.id == id) else {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(format!(
                "item not found: {id}"
            ))));
            return;
        };
        let item = &self.state.items[pos];
        if item.kind == crate::BotItemKind::Merge {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(
                "managed delivery".into(),
            )));
            return;
        }
        if item.status != BotItemStatus::Open {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(format!(
                "item {id} is not open (status: {})",
                item.status.as_key()
            ))));
            return;
        }
        if item.version != expected_version {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(format!(
                "version conflict for {id}: expected {expected_version}, actual {}",
                item.version
            ))));
            return;
        }
        let item = &mut self.state.items[pos];
        let prev_to = item.to_bot.clone();
        item.to_bot = to_bot.to_owned();
        if let Some(note) = note {
            item.note = note;
        }
        item.version = item.version.saturating_add(1);
        item.updated_at = now_secs();
        let rec = item.clone();
        self.push_inbox(
            InboxKind::BotItem,
            &format!("item:{}", rec.id),
            format!(
                "[{}] {} -> {} (reassigned)",
                rec.kind.as_key(),
                prev_to,
                rec.to_bot
            ),
            rec.title.clone(),
            None,
        );
        self.persist();
        self.publish_snapshot();
        self.emit(RuntimeEvent::StateChanged);
        self.emit(RuntimeEvent::BotItemUpdated(rec));
    }

    fn complete_bot_item(
        &mut self,
        id: &str,
        verdict: Option<BotItemVerdict>,
        note: String,
        expected_version: u64,
    ) {
        let Some(pos) = self.state.items.iter().position(|it| it.id == id) else {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(format!(
                "item not found: {id}"
            ))));
            return;
        };
        let item = &self.state.items[pos];
        if item.kind == crate::BotItemKind::Merge {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(
                "managed delivery".into(),
            )));
            return;
        }
        if item.status != BotItemStatus::Open {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(format!(
                "item {id} is not open (status: {})",
                item.status.as_key()
            ))));
            return;
        }
        if item.version != expected_version {
            self.emit(RuntimeEvent::Error(RuntimeError::InvalidArgument(format!(
                "version conflict for {id}: expected {expected_version}, actual {}",
                item.version
            ))));
            return;
        }
        let item = &mut self.state.items[pos];
        item.status = BotItemStatus::Done;
        item.verdict = verdict;
        item.note = note;
        item.version = item.version.saturating_add(1);
        item.updated_at = now_secs();
        let rec = item.clone();
        if rec.kind == crate::BotItemKind::Plan && rec.verdict == Some(BotItemVerdict::Pass) {
            let mut task = rec.clone();
            task.kind = crate::BotItemKind::Task;
            task.id = format!("item-{}", self.alloc_id());
            task.version = 1;
            task.status = BotItemStatus::Open;
            task.verdict = None;
            task.created_at = task.updated_at;
            task.title = format!("实施 {} · {}", rec.id, rec.title);
            std::mem::swap(&mut task.from_bot, &mut task.to_bot);
            self.push_inbox(
                InboxKind::BotItem,
                &format!("item:{}", task.id),
                format!("方案确认 · 请 {} 实施", task.to_bot),
                task.title.clone(),
                None,
            );
            self.state.items.insert(0, task.clone());
            self.emit(RuntimeEvent::BotItemUpdated(task));
        }
        if let Some((ticket, body)) = crate::delivery::candidate(&rec, &self.state.dispatches)
            && !self.state.items.iter().any(|i| {
                crate::delivery::Ticket::read(i).is_some_and(|t| {
                    t.key() == ticket.key()
                        && (i.from_bot != i.to_bot || rec.from_bot == rec.to_bot)
                })
            })
        {
            let mut merge = rec.clone();
            merge.id = format!("item-{}", self.alloc_id());
            merge.kind = crate::BotItemKind::Merge;
            merge.version = 1;
            merge.status = BotItemStatus::Open;
            merge.verdict = None;
            merge.created_at = merge.updated_at;
            merge.note = body;
            self.state.items.insert(0, merge);
        }
        let receipt_tag = match rec.verdict {
            Some(v) => format!("done:{}", v.as_key()),
            None => "done".to_owned(),
        };
        self.push_inbox(
            InboxKind::BotItem,
            &format!("item:{}", rec.id),
            format!("[{receipt_tag}] {} -> {}", rec.to_bot, rec.from_bot),
            rec.title.clone(),
            None,
        );
        self.persist();
        self.publish_snapshot();
        self.emit(RuntimeEvent::StateChanged);
        self.emit(RuntimeEvent::BotItemUpdated(rec));
    }

    fn publish_snapshot(&self) {
        let snap = RuntimeSnapshot {
            schedule_runs: self.state.schedule_runs.clone(),
            schedule_history: self.state.schedule_history.clone(),
            projects: self.state.projects.clone(),
            worktrees: self.worktrees.clone(),
            visible_worktrees: self.state.visible_worktrees.clone(),
            ui: self.state.ui.clone(),
            agent_tabs: self.state.agent_tabs.clone(),
            bots: self.state.bots.clone(),
            dispatches: self.state.dispatches.clone(),
            items: self.state.items.clone(),
            sessions: self.state.sessions.clone(),
            active_session: self.state.active_session.clone(),
            inbox: self.state.inbox.clone(),
            transcripts: self.transcripts.clone(),
            diff_report: self.diff_report.clone(),
            file_diff: self.file_diff.clone(),
            initialized: true,
        };
        *self.snapshot.lock().unwrap_or_else(PoisonError::into_inner) = snap;
    }

    fn try_persist(&mut self) -> Result<(), String> {
        match self.config.state_path.as_deref() {
            Some(path) => save_state(path, &self.state),
            None => Ok(()),
        }
    }

    fn persist(&mut self) {
        for (session, outcome) in self.pending_schedule_finishes.clone() {
            self.finish_schedule(
                &session,
                outcome.success,
                outcome.code.as_deref(),
                outcome.summary,
            );
        }
        for session in self.pending_session_closes.clone() {
            if !self.pending_schedule_finishes.contains_key(&session) {
                self.close_session(&session);
            }
        }
        match self.try_persist() {
            Ok(()) => self.dirty = !self.pending_schedule_finishes.is_empty(),
            Err(err) => {
                self.dirty = true;
                self.emit(RuntimeEvent::Error(RuntimeError::Persistence(err)));
            }
        }
    }

    fn emit(&self, event: RuntimeEvent) {
        let _ = self.events_tx.send(event.clone());
        if let Ok(mut list) = self.extra_event_txs.lock() {
            list.retain(|tx| tx.send(event.clone()).is_ok());
        }
        (self.wake)();
    }
}

fn registry_stamp(dir: &std::path::Path) -> std::io::Result<Option<SystemTime>> {
    match std::fs::metadata(dir) {
        Ok(meta) => meta.modified().map(Some),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn same_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    if a == b {
        return true;
    }
    match (
        winc_config::files::canonicalize(a),
        winc_config::files::canonicalize(b),
    ) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// 解析派工默认使用的客户端后端：目标工作区默认 > 来源 Bot 默认 > 全局默认（Codex）。
#[must_use]
pub fn resolve_dispatch_backend(
    projects: &[ProjectRecord],
    bots: &[crate::types::BotRecord],
    repo: &std::path::Path,
    from_bot: Option<&str>,
) -> Backend {
    let canonical_repo = worktree::resolve_repo_root(repo);
    if let Some(backend) = projects
        .iter()
        .find(|p| same_path(&p.root, &canonical_repo) || same_path(&p.root, repo))
        .and_then(|p| p.backend)
    {
        return backend;
    }
    if let Some(bot_id) = from_bot.map(str::trim).filter(|id| !id.is_empty())
        && let Some(bot) = bots.iter().find(|b| b.id == bot_id)
    {
        return bot.backend;
    }
    Backend::default()
}

/// 将旧版本误存为独立项目的附属工作树归并回其主仓库项目，并严格保持原始打开顺序。
fn normalize_projects_and_worktrees(state: &mut PersistedState) {
    let old_projects = std::mem::take(&mut state.projects);
    let mut merged: Vec<ProjectRecord> = Vec::new();
    for proj in old_projects {
        let main_root = worktree::resolve_repo_root(&proj.root);
        let is_linked = !same_path(&main_root, &proj.root);
        if let Some(existing) = merged.iter_mut().find(|p| same_path(&p.root, &main_root)) {
            existing.last_opened_at = existing.last_opened_at.max(proj.last_opened_at);
            if existing.backend.is_none() {
                existing.backend = proj.backend;
            }
        } else {
            let name = if is_linked {
                default_name(&main_root)
            } else {
                proj.name
            };
            merged.push(ProjectRecord {
                root: main_root.clone(),
                name,
                last_opened_at: proj.last_opened_at,
                color: proj.color,
                backend: proj.backend,
            });
        }
        if is_linked {
            let vis = state
                .visible_worktrees
                .entry(main_root.clone())
                .or_default();
            if !vis.iter().any(|p| same_path(p, &proj.root)) {
                vis.push(proj.root.clone());
            }
            for s in &mut state.sessions {
                if same_path(&s.project_root, &proj.root) {
                    s.project_root = main_root.clone();
                }
            }
            if state
                .ui
                .selected_project
                .as_deref()
                .is_some_and(|p| same_path(p, &proj.root))
            {
                state.ui.selected_project = Some(main_root.clone());
            }
        }
    }
    state.projects = merged;
}

fn map_item_kind(kind: ItemKind) -> TranscriptKind {
    match kind {
        ItemKind::User => TranscriptKind::User,
        ItemKind::Message => TranscriptKind::Message,
        ItemKind::Commentary | ItemKind::Plan | ItemKind::Compaction => TranscriptKind::Commentary,
        ItemKind::Command | ItemKind::Test | ItemKind::Read | ItemKind::Search => {
            TranscriptKind::Command
        }
        ItemKind::FileChange => TranscriptKind::FileChange,
        ItemKind::Error => TranscriptKind::Error,
        ItemKind::Subagent | ItemKind::Tool => TranscriptKind::Tool,
    }
}

fn upsert_transcript_item(list: &mut Vec<TranscriptEntry>, item: Item, done: bool) {
    let files = item
        .files
        .into_iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let entry = TranscriptEntry {
        id: item.id,
        kind: map_item_kind(item.kind),
        text: cap_text(&item.text),
        output: cap_text(&item.output),
        done,
        files,
    };
    if let Some(existing) = list.iter_mut().find(|e| e.id == entry.id) {
        *existing = entry;
    } else {
        list.push(entry);
        trim_transcript(list);
    }
}

fn trim_transcript(list: &mut Vec<TranscriptEntry>) {
    if list.len() > MAX_TRANSCRIPT_ITEMS {
        let drop_count = list.len() - MAX_TRANSCRIPT_ITEMS;
        list.drain(..drop_count);
    }
}

fn cap_text(text: &str) -> String {
    if text.len() <= MAX_TRANSCRIPT_TEXT_BYTES {
        return text.to_owned();
    }
    let mut end = MAX_TRANSCRIPT_TEXT_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn append_capped(dst: &mut String, chunk: &str) {
    if dst.len() >= MAX_TRANSCRIPT_TEXT_BYTES {
        return;
    }
    let room = MAX_TRANSCRIPT_TEXT_BYTES - dst.len();
    if chunk.len() <= room {
        dst.push_str(chunk);
        return;
    }
    let mut end = room;
    while end > 0 && !chunk.is_char_boundary(end) {
        end -= 1;
    }
    dst.push_str(&chunk[..end]);
}

/// 按 `backend` 合并上报额度，仅当新快照时间戳不早于现有快照时才覆盖。
fn merge_agent_quotas(
    existing: &mut Vec<crate::quota::AgentQuotaSnapshot>,
    incoming: Vec<crate::quota::AgentQuotaSnapshot>,
) {
    for snap in incoming {
        if let Some(cur) = existing.iter_mut().find(|q| q.backend == snap.backend) {
            if snap.updated_at >= cur.updated_at {
                *cur = snap;
            }
        } else {
            existing.push(snap);
        }
    }
}

fn parse_prefixed_id(id: &str, prefix: &str) -> Option<u64> {
    id.strip_prefix(prefix)?.parse::<u64>().ok()
}

fn next_id_from_state(state: &PersistedState) -> u64 {
    let mut max_id = state
        .schedule_history
        .iter()
        .filter_map(|r| parse_prefixed_id(&r.id, "sched-run-"))
        .max()
        .unwrap_or(0);
    for run in &state.schedule_history {
        if let Some(n) = run
            .session_id
            .as_deref()
            .and_then(|id| parse_prefixed_id(id, "session-"))
        {
            max_id = max_id.max(n);
        }
    }
    for d in &state.dispatches {
        if let Some(n) = parse_prefixed_id(&d.id, "dispatch-") {
            max_id = max_id.max(n);
        }
        if let Some(n) = parse_prefixed_id(&d.session_id, "session-") {
            max_id = max_id.max(n);
        }
    }
    for it in &state.items {
        if let Some(n) = parse_prefixed_id(&it.id, "item-") {
            max_id = max_id.max(n);
        }
    }
    for s in &state.sessions {
        if let Some(n) = parse_prefixed_id(&s.id, "session-") {
            max_id = max_id.max(n);
        }
    }
    for item in &state.inbox {
        if let Some(n) = parse_prefixed_id(&item.id, "inbox-") {
            max_id = max_id.max(n);
        }
        if let Some(n) = parse_prefixed_id(&item.session_id, "session-") {
            max_id = max_id.max(n);
        }
    }
    for bot in &state.bots {
        if let Some(n) = parse_prefixed_id(&bot.id, "bot-") {
            max_id = max_id.max(n);
        }
        for s in &bot.sessions {
            if let Some(n) = parse_prefixed_id(&s.id, "session-") {
                max_id = max_id.max(n);
            }
        }
    }
    max_id.saturating_add(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::time::Duration;
    use winc_agent::{
        Approval, ApprovalDecision, ApprovalKind, CommandApproval, Elicitation,
        ElicitationResponse, PermissionMode, Session, SubmitError,
    };

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    struct MockProvider {
        root: PathBuf,
        queue: VecDeque<AgentEvent>,
        submitted: Arc<Mutex<Vec<(PathBuf, String)>>>,
        wake: Arc<dyn Fn() + Send + Sync>,
        control: Option<Arc<MockControl>>,
    }

    impl AgentProvider for MockProvider {
        fn submit(&mut self, command: AgentCommand) -> Result<u64, SubmitError> {
            match command {
                AgentCommand::NewSession | AgentCommand::NewBotSession(..) | AgentCommand::Resume(_) => {
                    let (prov_id, action) = match command {
                        AgentCommand::Resume(id) => (id, "Resume"),
                        _ => (format!("p-{}", self.root.display()), "NewSession"),
                    };
                    self.queue.push_back(AgentEvent::SessionOpened(
                        1,
                        Session {
                            id: prov_id,
                            cwd: self.root.clone(),
                            title: format!("Session@{}", self.root.display()),
                            model: None,
                            effort: None,
                            updated_at: None,
                        },
                        Vec::new(),
                        None,
                    ));
                    self.submitted
                        .lock()
                        .unwrap()
                        .push((self.root.clone(), action.to_owned()));
                    (self.wake)();
                    Ok(1)
                }
                AgentCommand::Send { session, text, .. } => {
                    self.submitted
                        .lock()
                        .unwrap()
                        .push((self.root.clone(), format!("Send:{text}")));
                    let key = TurnKey {
                        session: session.clone(),
                        turn: "t-1".to_owned(),
                    };
                    self.queue
                        .push_back(AgentEvent::TurnStarted(Some(2), key.clone()));
                    // 每个 MockProvider 都故意返回相同的局部 ID=1，验证运行时全局 ID 隔离。
                    self.queue.push_back(AgentEvent::Approval(Approval {
                        id: 1,
                        turn: key.clone(),
                        item: "i-1".to_owned(),
                        kind: ApprovalKind::Command,
                        details: "Run test".to_owned(),
                        command: Some(CommandApproval {
                            command: Some(format!("echo {text}")),
                            ..Default::default()
                        }),
                        reviewable: true,
                        decisions: vec![ApprovalDecision::Accept, ApprovalDecision::Decline],
                    }));
                    self.queue.push_back(AgentEvent::Elicitation(Elicitation {
                        id: 1,
                        session,
                        message: format!("Question for {text}"),
                        fields: Vec::new(),
                    }));
                    (self.wake)();
                    Ok(2)
                }
                AgentCommand::Approve { approval, decision } => {
                    self.submitted.lock().unwrap().push((
                        self.root.clone(),
                        format!("Approve:{approval}:{decision:?}"),
                    ));
                    let key = TurnKey {
                        session: format!("p-{}", self.root.display()),
                        turn: "t-1".to_owned(),
                    };
                    self.queue.push_back(AgentEvent::ApprovalResolved(approval));
                    self.queue
                        .push_back(AgentEvent::TurnEnded(key, TurnStatus::Completed));
                    (self.wake)();
                    Ok(3)
                }
                AgentCommand::AnswerElicitation {
                    elicitation,
                    response,
                } => {
                    self.submitted.lock().unwrap().push((
                        self.root.clone(),
                        format!("Elicitation:{elicitation}:{response:?}"),
                    ));
                    self.queue
                        .push_back(AgentEvent::ElicitationResolved(elicitation));
                    (self.wake)();
                    Ok(4)
                }
                _ => Ok(99),
            }
        }

        fn drain(&mut self) -> Vec<AgentEvent> {
            if let Some(control) = &self.control {
                let injected: Vec<_> = control.inject.lock().unwrap().drain(..).collect();
                self.queue.extend(injected);
            }
            self.queue.drain(..).collect()
        }
    }

    /// 手动驱动的 Mock 连接：测试可向其注入事件并触发唤醒。
    struct MockControl {
        inject: Mutex<VecDeque<AgentEvent>>,
        wake: Arc<dyn Fn() + Send + Sync>,
    }

    impl MockControl {
        fn push(&self, event: AgentEvent) {
            self.inject.lock().unwrap().push_back(event);
            (self.wake)();
        }
    }

    struct MockFactory {
        submitted: Arc<Mutex<Vec<(PathBuf, String)>>>,
        /// 为 `Some` 时不自动发出 `Ready`，由测试通过 `MockControl` 手动注入。
        controls: Option<Arc<Mutex<Vec<Arc<MockControl>>>>>,
    }

    impl ProviderFactory for MockFactory {
        fn connect(
            &self,
            _backend: Backend,
            root: PathBuf,
            wake: Arc<dyn Fn() + Send + Sync>,
        ) -> std::io::Result<Box<dyn AgentProvider>> {
            let mut queue = VecDeque::new();
            let control = match &self.controls {
                Some(list) => {
                    let control = Arc::new(MockControl {
                        inject: Mutex::new(VecDeque::new()),
                        wake: Arc::clone(&wake),
                    });
                    list.lock().unwrap().push(Arc::clone(&control));
                    Some(control)
                }
                None => {
                    queue.push_back(AgentEvent::Ready {
                        login_required: false,
                    });
                    None
                }
            };
            Ok(Box::new(MockProvider {
                root,
                queue,
                submitted: Arc::clone(&self.submitted),
                wake,
                control,
            }))
        }
    }

    fn wait_until(mut cond: impl FnMut() -> bool) {
        for _ in 0..200 {
            if cond() {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for runtime condition");
    }

    #[test]
    fn routes_concurrent_sessions_and_isolates_approval_ids_and_persists() {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let state_dir =
            std::env::temp_dir().join(format!("winc-ade-rt-test-{}-{seq}", std::process::id()));
        let state_path = state_dir.join("ade-state.json");
        let submitted = Arc::new(Mutex::new(Vec::new()));
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);

        let mut rt = InProcessTransport::start(
            RuntimeConfig {
                state_path: Some(state_path.clone()),
                ..RuntimeConfig::default()
            },
            Arc::new(MockFactory {
                submitted: Arc::clone(&submitted),
                controls: None,
            }),
            move || {
                wakes_cb.fetch_add(1, Ordering::Relaxed);
            },
        );

        rt.send(RuntimeCommand::Ping).unwrap();
        wait_until(|| rt.drain_events().contains(&RuntimeEvent::Pong));

        rt.send(RuntimeCommand::StartSession {
            backend: Backend::Codex,
            project_root: PathBuf::from("/repo/a"),
            worktree_path: PathBuf::from("/repo/a"),
            title: Some("Alpha".to_owned()),
        })
        .unwrap();
        rt.send(RuntimeCommand::StartSession {
            backend: Backend::Claude,
            project_root: PathBuf::from("/repo/b"),
            worktree_path: PathBuf::from("/repo/b/wt"),
            title: Some("Beta".to_owned()),
        })
        .unwrap();

        wait_until(|| {
            let snap = rt.snapshot();
            snap.sessions.len() == 2
                && snap
                    .sessions
                    .iter()
                    .all(|s| s.provider_session_id.is_some() && s.status == SessionStatus::Ready)
        });

        let snap = rt.snapshot();
        let s1 = snap.sessions[0].id.clone();
        let s2 = snap.sessions[1].id.clone();

        rt.send(RuntimeCommand::SendPrompt {
            session_id: s1.clone(),
            text: "one".to_owned(),
            model: None,
            effort: None,
            permissions: PermissionMode::default(),
            plan_mode: false,
        })
        .unwrap();
        rt.send(RuntimeCommand::SendPrompt {
            session_id: s2.clone(),
            text: "two".to_owned(),
            model: None,
            effort: None,
            permissions: PermissionMode::default(),
            plan_mode: false,
        })
        .unwrap();

        wait_until(|| {
            let snap = rt.snapshot();
            snap.inbox
                .iter()
                .filter(|i| i.kind == InboxKind::ApprovalPending)
                .count()
                == 2
                && snap
                    .inbox
                    .iter()
                    .filter(|i| i.kind == InboxKind::ElicitationPending)
                    .count()
                    == 2
        });

        let snap = rt.snapshot();
        let a1 = snap
            .inbox
            .iter()
            .find(|i| i.kind == InboxKind::ApprovalPending && i.session_id == s1)
            .unwrap()
            .request_id
            .unwrap();
        let a2 = snap
            .inbox
            .iter()
            .find(|i| i.kind == InboxKind::ApprovalPending && i.session_id == s2)
            .unwrap()
            .request_id
            .unwrap();
        assert_ne!(a1, a2, "global approval IDs must not collide");

        let e1 = snap
            .inbox
            .iter()
            .find(|i| i.kind == InboxKind::ElicitationPending && i.session_id == s1)
            .unwrap()
            .request_id
            .unwrap();

        rt.send(RuntimeCommand::RespondApproval {
            approval_id: a1,
            decision: ApprovalDecision::Accept,
        })
        .unwrap();
        rt.send(RuntimeCommand::RespondElicitation {
            elicitation_id: e1,
            response: ElicitationResponse::Accept(Vec::new()),
        })
        .unwrap();

        wait_until(|| {
            let snap = rt.snapshot();
            !snap.inbox.iter().any(|i| i.request_id == Some(a1))
                && !snap.inbox.iter().any(|i| i.request_id == Some(e1))
                && snap
                    .inbox
                    .iter()
                    .any(|i| i.kind == InboxKind::TurnCompleted && i.session_id == s1)
        });

        let completed_id = rt
            .snapshot()
            .inbox
            .iter()
            .find(|i| i.kind == InboxKind::TurnCompleted && i.session_id == s1)
            .unwrap()
            .id
            .clone();
        rt.send(RuntimeCommand::MarkInboxRead {
            id: completed_id.clone(),
        })
        .unwrap();
        wait_until(|| {
            rt.snapshot()
                .inbox
                .iter()
                .find(|i| i.id == completed_id)
                .is_some_and(|i| i.state == InboxState::Read)
        });

        assert!(wakes.load(Ordering::Relaxed) > 0);
        rt.shutdown();

        // 验证持久化后重启加载能恢复项目、会话和收件箱状态。
        let loaded = load_state(&state_path).expect("persisted ade-state.json should load");
        assert_eq!(loaded.projects.len(), 2);
        assert_eq!(loaded.sessions.len(), 2);
        assert!(
            loaded
                .sessions
                .iter()
                .all(|s| s.status == SessionStatus::Idle)
        );
        assert!(
            loaded
                .inbox
                .iter()
                .any(|i| i.id == completed_id && i.state == InboxState::Read)
        );

        // 验证重启后 start() 返回瞬间即可读到已恢复的项目、工作区与 UI 状态（无异步首帧竞态）。
        let restarted = InProcessTransport::start(
            RuntimeConfig {
                state_path: Some(state_path),
                ..RuntimeConfig::default()
            },
            Arc::new(MockFactory {
                submitted: Arc::clone(&submitted),
                controls: None,
            }),
            || {},
        );
        let snap = restarted.snapshot();
        assert!(snap.initialized);
        assert_eq!(snap.projects.len(), 2);
        assert_eq!(snap.sessions.len(), 2);
        drop(restarted);

        let _ = std::fs::remove_dir_all(&state_dir);
    }

    #[test]
    fn dispatches_task_auto_sends_brief_and_writes_inbox_on_completion() {
        let dir = std::env::temp_dir().join(format!(
            "winc-ade-dispatch-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let worktree = dir.join("wt-feat");
        std::fs::create_dir_all(&worktree).unwrap();
        let state_path = dir.join("ade-state.json");
        let submitted = Arc::new(Mutex::new(Vec::new()));

        let mut rt = InProcessTransport::start(
            RuntimeConfig {
                state_path: Some(state_path),
                ..RuntimeConfig::default()
            },
            Arc::new(MockFactory {
                submitted: Arc::clone(&submitted),
                controls: None,
            }),
            || {},
        );

        rt.send(RuntimeCommand::DispatchTask(DispatchRequest {
            repo: dir.clone(),
            branch: "feat/bot-dispatch".to_owned(),
            base_ref: None,
            backend: Some(Backend::Codex),
            brief: "实现功能并跑测试".to_owned(),
            from_bot: Some("bot-1".to_owned()),
            worktree_path: Some(worktree.clone()),
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: Vec::new(),
        }))
        .unwrap();

        wait_until(|| {
            let snap = rt.snapshot();
            snap.dispatches.len() == 1
                && snap.sessions.len() == 1
                && !snap.sessions[0].pending_approvals.is_empty()
        });
        assert!(
            submitted
                .lock()
                .unwrap()
                .iter()
                .any(|(_, msg)| msg == "Send:实现功能并跑测试")
        );

        let approval_id = rt.snapshot().sessions[0].pending_approvals[0];
        rt.send(RuntimeCommand::RespondApproval {
            approval_id,
            decision: winc_agent::ApprovalDecision::Accept,
        })
        .unwrap();

        wait_until(|| {
            let snap = rt.snapshot();
            snap.dispatches[0].status == DispatchStatus::Completed
                && snap
                    .inbox
                    .iter()
                    .any(|i| i.kind == InboxKind::TurnCompleted && i.summary.contains("bot-1"))
        });

        let snap = rt.snapshot();
        assert_eq!(snap.dispatches[0].branch, "feat/bot-dispatch");
        assert_eq!(snap.dispatches[0].worktree, worktree);
        assert!(
            snap.dispatches[0]
                .summary
                .as_deref()
                .is_some_and(|s| s.contains("已完成"))
        );

        rt.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_dispatch_dir(tag: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "winc-ade-{tag}-{}-{seq}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ))
    }

    fn dispatch_req(
        dir: &std::path::Path,
        worktree: &std::path::Path,
        branch: &str,
        brief: &str,
    ) -> RuntimeCommand {
        RuntimeCommand::DispatchTask(DispatchRequest {
            repo: dir.to_path_buf(),
            branch: branch.to_owned(),
            base_ref: None,
            backend: Some(Backend::Codex),
            brief: brief.to_owned(),
            from_bot: Some("bot-2".to_owned()),
            worktree_path: Some(worktree.to_path_buf()),
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: Vec::new(),
        })
    }

    #[test]
    fn dispatch_waits_for_ready_before_new_session_and_sends_brief() {
        let dir = temp_dispatch_dir("dispatch-ready");
        let worktree = dir.join("wt");
        std::fs::create_dir_all(&worktree).unwrap();
        let submitted = Arc::new(Mutex::new(Vec::new()));
        let controls = Arc::new(Mutex::new(Vec::new()));
        let mut rt = InProcessTransport::start(
            RuntimeConfig::default(),
            Arc::new(MockFactory {
                submitted: Arc::clone(&submitted),
                controls: Some(Arc::clone(&controls)),
            }),
            || {},
        );

        rt.send(dispatch_req(&dir, &worktree, "feat/ready", "do it"))
            .unwrap();
        wait_until(|| rt.snapshot().dispatches.len() == 1 && controls.lock().unwrap().len() == 1);
        // 给协调线程留出处理时间，确认 Ready 前确实没有提交 NewSession。
        rt.send(RuntimeCommand::Ping).unwrap();
        wait_until(|| rt.drain_events().contains(&RuntimeEvent::Pong));
        assert!(
            submitted.lock().unwrap().is_empty(),
            "NewSession sent before Ready"
        );
        assert_eq!(rt.snapshot().dispatches[0].status, DispatchStatus::Running);

        let control = Arc::clone(&controls.lock().unwrap()[0]);
        control.push(AgentEvent::Ready {
            login_required: false,
        });
        wait_until(|| {
            submitted
                .lock()
                .unwrap()
                .iter()
                .any(|(_, m)| m == "Send:do it")
        });
        let log: Vec<String> = submitted
            .lock()
            .unwrap()
            .iter()
            .map(|(_, m)| m.clone())
            .collect();
        assert_eq!(log[0], "NewSession");
        assert_eq!(log[1], "Send:do it");
        assert_eq!(log.iter().filter(|m| *m == "NewSession").count(), 1);

        // 重复 Ready 不应再次提交 NewSession。
        control.push(AgentEvent::Ready {
            login_required: false,
        });
        rt.send(RuntimeCommand::Ping).unwrap();
        wait_until(|| rt.drain_events().contains(&RuntimeEvent::Pong));
        assert_eq!(
            submitted
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, m)| m == "NewSession")
                .count(),
            1
        );

        rt.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dispatch_marks_failed_and_pushes_inbox_on_request_failed_or_disconnect() {
        let dir = temp_dispatch_dir("dispatch-fail");
        let wt_a = dir.join("wt-a");
        let wt_b = dir.join("wt-b");
        std::fs::create_dir_all(&wt_a).unwrap();
        std::fs::create_dir_all(&wt_b).unwrap();
        let submitted = Arc::new(Mutex::new(Vec::new()));
        let controls = Arc::new(Mutex::new(Vec::new()));
        let mut rt = InProcessTransport::start(
            RuntimeConfig::default(),
            Arc::new(MockFactory {
                submitted: Arc::clone(&submitted),
                controls: Some(Arc::clone(&controls)),
            }),
            || {},
        );

        rt.send(dispatch_req(&dir, &wt_a, "feat/a", "brief a"))
            .unwrap();
        rt.send(dispatch_req(&dir, &wt_b, "feat/b", "brief b"))
            .unwrap();
        wait_until(|| rt.snapshot().dispatches.len() == 2 && controls.lock().unwrap().len() == 2);
        let (ctl_a, ctl_b) = {
            let list = controls.lock().unwrap();
            (Arc::clone(&list[0]), Arc::clone(&list[1]))
        };

        ctl_a.push(AgentEvent::RequestFailed(
            1,
            winc_agent::Failure::Rejected(-32000),
        ));
        ctl_b.push(AgentEvent::Disconnected(winc_agent::Failure::Exited));

        wait_until(|| {
            let snap = rt.snapshot();
            snap.dispatches
                .iter()
                .all(|d| d.status == DispatchStatus::Failed)
                && snap
                    .inbox
                    .iter()
                    .filter(|i| i.kind == InboxKind::TurnFailed)
                    .count()
                    == 2
        });
        let snap = rt.snapshot();
        assert!(snap.dispatches.iter().all(|d| d.summary.is_some()));
        assert!(
            snap.inbox
                .iter()
                .any(|i| i.kind == InboxKind::TurnFailed && i.title.contains("feat/a"))
        );
        assert!(
            snap.inbox
                .iter()
                .any(|i| i.kind == InboxKind::TurnFailed && i.title.contains("feat/b"))
        );
        // 失败后再次到达的事件不应重复写入 Inbox。
        ctl_a.push(AgentEvent::RequestFailed(
            2,
            winc_agent::Failure::Rejected(-32000),
        ));
        rt.send(RuntimeCommand::Ping).unwrap();
        wait_until(|| rt.drain_events().contains(&RuntimeEvent::Pong));
        assert_eq!(
            rt.snapshot()
                .inbox
                .iter()
                .filter(|i| i.kind == InboxKind::TurnFailed)
                .count(),
            2
        );
        assert!(submitted.lock().unwrap().is_empty());

        rt.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_managed_dispatch_skips_provider_and_accepts_status_updates() {
        let dir = temp_dispatch_dir("dispatch-host");
        let worktree = dir.join("wt");
        std::fs::create_dir_all(&worktree).unwrap();
        let submitted = Arc::new(Mutex::new(Vec::new()));
        let controls = Arc::new(Mutex::new(Vec::new()));
        let mut rt = InProcessTransport::start(
            RuntimeConfig {
                state_path: None,
                host_managed_dispatch: true,
            },
            Arc::new(MockFactory {
                submitted: Arc::clone(&submitted),
                controls: Some(Arc::clone(&controls)),
            }),
            || {},
        );

        let mut request = dispatch_req(&dir, &worktree, "feat/host", "host brief");
        if let RuntimeCommand::DispatchTask(req) = &mut request {
            req.base_ref = Some("base".into());
        }
        rt.send(request).unwrap();
        wait_until(|| {
            rt.drain_events()
                .iter()
                .any(|e| matches!(e, RuntimeEvent::TaskDispatched(_)))
        });
        let snap = rt.snapshot();
        assert_eq!(snap.dispatches.len(), 1);
        assert_eq!(snap.dispatches[0].status, DispatchStatus::Running);
        assert!(snap.sessions.is_empty(), "no shadow runtime session");
        assert!(controls.lock().unwrap().is_empty(), "no provider connected");
        assert!(
            snap.visible_worktrees
                .values()
                .any(|v| v.iter().any(|p| same_path(p, &worktree)))
        );
        let dispatch_id = snap.dispatches[0].id.clone();

        rt.send(RuntimeCommand::UpdateDispatchStatus {
            dispatch_id: dispatch_id.clone(),
            status: DispatchStatus::Completed,
            summary: Some("done".to_owned()),
            provider_session_id: Some("thread-9".to_owned()),
            error_code: None,
            retry_at: None,
        })
        .unwrap();
        wait_until(|| rt.snapshot().dispatches[0].status == DispatchStatus::Completed);
        let snap = rt.snapshot();
        assert_eq!(snap.dispatches[0].session_id, "thread-9");
        assert_eq!(snap.dispatches[0].summary.as_deref(), Some("done"));
        assert_eq!(
            snap.inbox
                .iter()
                .filter(|i| i.kind == InboxKind::TurnCompleted && i.session_id == "thread-9")
                .count(),
            1
        );

        // 重复回写同一终态不应重复写入 Inbox。
        rt.send(RuntimeCommand::UpdateDispatchStatus {
            dispatch_id,
            status: DispatchStatus::Completed,
            summary: None,
            provider_session_id: None,
            error_code: None,
            retry_at: None,
        })
        .unwrap();
        rt.send(RuntimeCommand::Ping).unwrap();
        wait_until(|| rt.drain_events().contains(&RuntimeEvent::Pong));
        assert_eq!(rt.snapshot().inbox.len(), 1);
        assert!(submitted.lock().unwrap().is_empty());

        for (n, reviewer, risk, expected) in [
            (0, "bot-2", None, 0),
            (1, "bot-2", Some("high"), 0),
            (2, "bot-2", Some("low"), 1),
            (3, "architect", Some("high"), 2),
            (4, "architect", Some("high"), 2),
        ] {
            rt.send(RuntimeCommand::CreateBotItem(BotItemRequest {
                from_bot: "bot-2".into(),
                to_bot: reviewer.into(),
                kind: if reviewer == "bot-2" {
                    crate::BotItemKind::Task
                } else {
                    crate::BotItemKind::Review
                },
                worktree: Some(worktree.clone()),
                branch: Some("feat/host".into()),
                title: format!("review {n}"),
                note: String::new(),
            }))
            .unwrap();
            wait_until(|| {
                rt.snapshot()
                    .items
                    .iter()
                    .any(|i| i.title == format!("review {n}"))
            });
            let id = rt.snapshot().items[0].id.clone();
            let note = match risk {
                None => "worker: tested and approved".to_owned(),
                Some(risk) => serde_json::json!({
                    "sha":"a".repeat(40),"risk":risk,"tests":true,"build":true,"evidence":"reviewed"
                })
                .to_string(),
            };
            rt.send(RuntimeCommand::CompleteBotItem {
                id: id.clone(),
                expected_version: 1,
                verdict: Some(BotItemVerdict::Pass),
                note,
            })
            .unwrap();
            wait_until(|| {
                rt.snapshot()
                    .items
                    .iter()
                    .any(|i| i.id == id && i.status == BotItemStatus::Done)
            });
            assert_eq!(
                rt.snapshot()
                    .items
                    .iter()
                    .filter(|i| i.kind == crate::BotItemKind::Merge)
                    .count(),
                expected
            );
        }
        rt.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restart_initializes_next_id_past_existing_persisted_ids() {
        let dir = temp_dispatch_dir("restart-id");
        std::fs::create_dir_all(&dir).unwrap();
        let state_path = dir.join("ade-state.json");
        let worktree = dir.join("wt");
        std::fs::create_dir_all(&worktree).unwrap();

        let persisted = PersistedState {
            dispatches: vec![DispatchRecord {
                id: "dispatch-3".to_owned(),
                repo: dir.clone(),
                branch: "feat/old".to_owned(),
                base_ref: None,
                worktree: worktree.clone(),
                backend: Backend::Codex,
                brief: "old".to_owned(),
                from_bot: None,
                model: None,
                effort: None,
                permissions: None,
                fallback_backends: Vec::new(),
                session_id: "session-2".to_owned(),
                status: DispatchStatus::Completed,
                summary: None,
                error_code: None,
                retry_at: None,
                requested_backend: None,
                fallback_reason: None,
                created_at: 1,
                updated_at: 1,
            }],
            sessions: vec![SessionRecord {
                id: "session-7".to_owned(),
                backend: Backend::Codex,
                provider_session_id: None,
                project_root: dir.clone(),
                worktree_path: worktree.clone(),
                title: "old".to_owned(),
                status: SessionStatus::Idle,
                active_turn: None,
                last_turn_status: None,
                last_error: None,
                pending_approvals: Vec::new(),
                pending_elicitations: Vec::new(),
                updated_at: 1,
            }],
            inbox: vec![InboxItem {
                id: "inbox-5".to_owned(),
                kind: InboxKind::TurnCompleted,
                session_id: "session-7".to_owned(),
                title: "done".to_owned(),
                summary: "ok".to_owned(),
                request_id: None,
                state: InboxState::Unread,
                created_at: 1,
            }],
            ..PersistedState::default()
        };
        assert_eq!(next_id_from_state(&persisted), 8);
        save_state(&state_path, &persisted).unwrap();

        let submitted = Arc::new(Mutex::new(Vec::new()));
        let mut rt = InProcessTransport::start(
            RuntimeConfig {
                state_path: Some(state_path),
                host_managed_dispatch: true,
            },
            Arc::new(MockFactory {
                submitted,
                controls: None,
            }),
            || {},
        );
        rt.send(dispatch_req(&dir, &worktree, "feat/new", "new task"))
            .unwrap();
        wait_until(|| rt.snapshot().dispatches.len() == 2);
        let newest = &rt.snapshot().dispatches[0];
        let num: u64 = newest
            .id
            .strip_prefix("dispatch-")
            .expect("dispatch- prefix")
            .parse()
            .expect("numeric dispatch id");
        assert!(num >= 8, "expected new dispatch id >= 8, got {}", newest.id);
        rt.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dispatch_rejects_when_quota_exhausted_without_fallback() {
        let dir = temp_dispatch_dir("quota-reject");
        std::fs::create_dir_all(&dir).unwrap();
        let missing_wt = dir.join("should-not-exist");
        let submitted = Arc::new(Mutex::new(Vec::new()));
        let mut rt = InProcessTransport::start(
            RuntimeConfig::default(),
            Arc::new(MockFactory {
                submitted: Arc::clone(&submitted),
                controls: None,
            }),
            || {},
        );

        let now = now_secs();
        rt.send(RuntimeCommand::ReportAgentQuotas(vec![
            crate::quota::AgentQuotaSnapshot {
                backend: Backend::Codex,
                tier: None,
                buckets: vec![crate::quota::QuotaBucket {
                    group: "Codex".to_owned(),
                    label: "5h".to_owned(),
                    window_minutes: 300,
                    remaining_pct: 0.0,
                    resets_at: Some(now + 3600),
                    note: None,
                }],
                updated_at: now,
                error: None,
            },
        ]))
        .unwrap();
        rt.send(RuntimeCommand::DispatchTask(DispatchRequest {
            repo: dir.clone(),
            branch: "feat/quota-reject".to_owned(),
            base_ref: None,
            backend: Some(Backend::Codex),
            brief: "do work".to_owned(),
            from_bot: None,
            worktree_path: Some(missing_wt.clone()),
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: Vec::new(),
        }))
        .unwrap();

        let mut error_payload = None;
        wait_until(|| {
            for ev in rt.drain_events() {
                if let RuntimeEvent::Error(RuntimeError::Provider(msg)) = ev {
                    error_payload = Some(msg);
                    return true;
                }
            }
            false
        });
        let msg = error_payload.expect("expected quota error");
        let parsed = winc_config::Json::parse(&msg).expect("error should be valid JSON");
        assert_eq!(
            parsed.get("error").and_then(winc_config::Json::as_str),
            Some("quota_exceeded")
        );
        assert_eq!(
            parsed.get("backend").and_then(winc_config::Json::as_str),
            Some("codex")
        );
        assert!(parsed.get("retryAt").is_some());
        assert!(!missing_wt.exists());
        assert!(rt.snapshot().dispatches.is_empty());
        assert!(rt.snapshot().sessions.is_empty());

        rt.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dispatch_rejects_fallback_and_non_default_backend_and_enforces_priority() {
        let dir = temp_dispatch_dir("default-lock");
        let worktree = dir.join("wt");
        std::fs::create_dir_all(&worktree).unwrap();
        let submitted = Arc::new(Mutex::new(Vec::new()));
        let mut rt = InProcessTransport::start(
            RuntimeConfig {
                state_path: None,
                host_managed_dispatch: true,
            },
            Arc::new(MockFactory {
                submitted: Arc::clone(&submitted),
                controls: None,
            }),
            || {},
        );

        // 注册项目（默认未设置 backend）与默认后端为 Claude 的 Bot。
        rt.send(RuntimeCommand::AddProject {
            root: dir.clone(),
            name: Some("demo".to_owned()),
        })
        .unwrap();
        rt.send(RuntimeCommand::SaveBots(vec![crate::types::BotRecord {
            id: "bot-claude".to_owned(),
            name: "ClaudeBot".to_owned(),
            avatar: None,
            color: None,
            backend: Backend::Claude,
            workspace_dir: None,
            system_prompt: String::new(),
            memory_enabled: true,
            sessions: Vec::new(),
            created_at: 1,
        }]))
        .unwrap();
        wait_until(|| !rt.snapshot().projects.is_empty() && !rt.snapshot().bots.is_empty());

        // 1) 未设置工作区默认客户端时，省略 backend 应回退到来源 Bot 的 Claude。
        rt.send(RuntimeCommand::DispatchTask(DispatchRequest {
            repo: dir.clone(),
            branch: "feat/bot-default".to_owned(),
            base_ref: None,
            backend: None,
            brief: "use bot default".to_owned(),
            from_bot: Some("bot-claude".to_owned()),
            worktree_path: Some(worktree.clone()),
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: Vec::new(),
        }))
        .unwrap();
        wait_until(|| rt.snapshot().dispatches.len() == 1);
        assert_eq!(rt.snapshot().dispatches[0].backend, Backend::Claude);

        // 2) 试图传入非默认客户端（Codex）应被拒绝。
        let _ = rt.drain_events();
        rt.send(RuntimeCommand::DispatchTask(DispatchRequest {
            repo: dir.clone(),
            branch: "feat/wrong-client".to_owned(),
            base_ref: None,
            backend: Some(Backend::Codex),
            brief: "try switch".to_owned(),
            from_bot: Some("bot-claude".to_owned()),
            worktree_path: Some(worktree.clone()),
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: Vec::new(),
        }))
        .unwrap();
        let mut wrong_err = None;
        wait_until(|| {
            for ev in rt.drain_events() {
                if let RuntimeEvent::Error(RuntimeError::Provider(msg)) = ev {
                    wrong_err = Some(msg);
                    return true;
                }
            }
            false
        });
        assert!(
            wrong_err
                .as_deref()
                .is_some_and(|m| m.contains("not allowed") && m.contains("claude")),
            "unexpected err: {wrong_err:?}"
        );
        assert_eq!(rt.snapshot().dispatches.len(), 1);

        // 3) 试图配置 fallback_backends（即使额度耗尽）也必须被拒绝，不能自动切换。
        let now = now_secs();
        rt.send(RuntimeCommand::ReportAgentQuotas(vec![
            crate::quota::AgentQuotaSnapshot {
                backend: Backend::Claude,
                tier: None,
                buckets: vec![crate::quota::QuotaBucket {
                    group: "Claude".to_owned(),
                    label: "5h".to_owned(),
                    window_minutes: 300,
                    remaining_pct: 0.0,
                    resets_at: Some(now + 1800),
                    note: None,
                }],
                updated_at: now,
                error: None,
            },
        ]))
        .unwrap();
        let _ = rt.drain_events();
        rt.send(RuntimeCommand::DispatchTask(DispatchRequest {
            repo: dir.clone(),
            branch: "feat/fb-denied".to_owned(),
            base_ref: None,
            backend: Some(Backend::Claude),
            brief: "try fallback".to_owned(),
            from_bot: Some("bot-claude".to_owned()),
            worktree_path: Some(worktree.clone()),
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: vec![Backend::Antigravity],
        }))
        .unwrap();
        let mut fb_err = None;
        wait_until(|| {
            for ev in rt.drain_events() {
                if let RuntimeEvent::Error(RuntimeError::Provider(msg)) = ev {
                    fb_err = Some(msg);
                    return true;
                }
            }
            false
        });
        assert!(
            fb_err
                .as_deref()
                .is_some_and(|m| m.contains("fallback") && m.contains("default client")),
            "unexpected err: {fb_err:?}"
        );

        // 4) 设置工作区默认客户端为 Antigravity 后，优先于来源 Bot 的 Claude。
        rt.send(RuntimeCommand::SetProjectBackend {
            repo: dir.clone(),
            backend: Some(Backend::Antigravity),
        })
        .unwrap();
        wait_until(|| rt.snapshot().projects[0].backend == Some(Backend::Antigravity));
        rt.send(RuntimeCommand::DispatchTask(DispatchRequest {
            repo: dir.clone(),
            branch: "feat/ws-default".to_owned(),
            base_ref: None,
            backend: None,
            brief: "use workspace default".to_owned(),
            from_bot: Some("bot-claude".to_owned()),
            worktree_path: Some(worktree.clone()),
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: Vec::new(),
        }))
        .unwrap();
        wait_until(|| rt.snapshot().dispatches.len() == 2);
        assert_eq!(rt.snapshot().dispatches[0].backend, Backend::Antigravity);

        // 5) 此时传 Bot 的 Claude 也会被拒绝，必须使用工作区默认 Antigravity。
        let _ = rt.drain_events();
        rt.send(RuntimeCommand::DispatchTask(DispatchRequest {
            repo: dir.clone(),
            branch: "feat/ws-lock".to_owned(),
            base_ref: None,
            backend: Some(Backend::Claude),
            brief: "try bot client".to_owned(),
            from_bot: Some("bot-claude".to_owned()),
            worktree_path: Some(worktree.clone()),
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: Vec::new(),
        }))
        .unwrap();
        let mut lock_err = None;
        wait_until(|| {
            for ev in rt.drain_events() {
                if let RuntimeEvent::Error(RuntimeError::Provider(msg)) = ev {
                    lock_err = Some(msg);
                    return true;
                }
            }
            false
        });
        assert!(
            lock_err
                .as_deref()
                .is_some_and(|m| m.contains("claude") && m.contains("antigravity")),
            "unexpected err: {lock_err:?}"
        );
        assert_eq!(rt.snapshot().dispatches.len(), 2);

        rt.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dispatch_evaluates_antigravity_quota_per_model_group() {
        let dir = temp_dispatch_dir("quota-agy-group");
        let worktree = dir.join("wt");
        std::fs::create_dir_all(&worktree).unwrap();
        let submitted = Arc::new(Mutex::new(Vec::new()));
        let mut rt = InProcessTransport::start(
            RuntimeConfig {
                state_path: None,
                host_managed_dispatch: true,
            },
            Arc::new(MockFactory {
                submitted: Arc::clone(&submitted),
                controls: None,
            }),
            || {},
        );

        let now = now_secs();
        let tp_reset = now + 2 * 3_600 + 18 * 60;
        rt.send(RuntimeCommand::ReportAgentQuotas(vec![
            crate::quota::AgentQuotaSnapshot {
                backend: Backend::Antigravity,
                tier: None,
                buckets: vec![
                    crate::quota::QuotaBucket {
                        group: "Gemini Models".to_owned(),
                        label: "周".to_owned(),
                        window_minutes: 10_080,
                        remaining_pct: 27.0,
                        resets_at: Some(now + 86_400),
                        note: None,
                    },
                    crate::quota::QuotaBucket {
                        group: "Gemini Models".to_owned(),
                        label: "5h".to_owned(),
                        window_minutes: 300,
                        remaining_pct: 39.0,
                        resets_at: Some(now + 3_600),
                        note: None,
                    },
                    crate::quota::QuotaBucket {
                        group: "Claude and GPT models".to_owned(),
                        label: "周".to_owned(),
                        window_minutes: 10_080,
                        remaining_pct: 50.0,
                        resets_at: Some(now + 86_400),
                        note: None,
                    },
                    crate::quota::QuotaBucket {
                        group: "Claude and GPT models".to_owned(),
                        label: "5h".to_owned(),
                        window_minutes: 300,
                        remaining_pct: 0.0,
                        resets_at: Some(tp_reset),
                        note: None,
                    },
                ],
                updated_at: now,
                error: None,
            },
        ]))
        .unwrap();

        // 1) 未指定 model：Gemini 组仍可用，应放行入队（先设置项目默认后端为 Antigravity）。
        rt.send(RuntimeCommand::AddProject {
            root: dir.clone(),
            name: Some("agy-proj".to_owned()),
        })
        .unwrap();
        rt.send(RuntimeCommand::SetProjectBackend {
            repo: dir.clone(),
            backend: Some(Backend::Antigravity),
        })
        .unwrap();
        wait_until(|| {
            rt.snapshot()
                .projects
                .first()
                .is_some_and(|p| p.backend == Some(Backend::Antigravity))
        });

        rt.send(RuntimeCommand::DispatchTask(DispatchRequest {
            repo: dir.clone(),
            branch: "feat/agy-default".to_owned(),
            base_ref: None,
            backend: Some(Backend::Antigravity),
            brief: "default model".to_owned(),
            from_bot: None,
            worktree_path: Some(worktree.clone()),
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: Vec::new(),
        }))
        .unwrap();
        wait_until(|| rt.snapshot().dispatches.len() == 1);

        // 2) 指定 Gemini 模型：应放行入队。
        rt.send(RuntimeCommand::DispatchTask(DispatchRequest {
            repo: dir.clone(),
            branch: "feat/agy-gemini".to_owned(),
            base_ref: None,
            backend: Some(Backend::Antigravity),
            brief: "gemini model".to_owned(),
            from_bot: None,
            worktree_path: Some(worktree.clone()),
            model: Some("Gemini Helium".to_owned()),
            effort: None,
            permissions: None,
            fallback_backends: Vec::new(),
        }))
        .unwrap();
        wait_until(|| rt.snapshot().dispatches.len() == 2);

        // 3) 指定 Claude 模型：命中耗尽分组，应拒绝并返回该组倒计时。
        let _ = rt.drain_events();
        rt.send(RuntimeCommand::DispatchTask(DispatchRequest {
            repo: dir.clone(),
            branch: "feat/agy-claude".to_owned(),
            base_ref: None,
            backend: Some(Backend::Antigravity),
            brief: "claude model".to_owned(),
            from_bot: None,
            worktree_path: Some(worktree.clone()),
            model: Some("Claude Sonnet 5.5".to_owned()),
            effort: None,
            permissions: None,
            fallback_backends: Vec::new(),
        }))
        .unwrap();

        let mut error_payload = None;
        wait_until(|| {
            for ev in rt.drain_events() {
                if let RuntimeEvent::Error(RuntimeError::Provider(msg)) = ev {
                    error_payload = Some(msg);
                    return true;
                }
            }
            false
        });
        let msg = error_payload.expect("expected quota error for claude group");
        let parsed = winc_config::Json::parse(&msg).expect("error should be valid JSON");
        assert_eq!(
            parsed.get("error").and_then(winc_config::Json::as_str),
            Some("quota_exceeded")
        );
        assert_eq!(
            parsed.get("backend").and_then(winc_config::Json::as_str),
            Some("antigravity")
        );
        let retry_at = parsed
            .get("retryAt")
            .and_then(winc_config::Json::as_str)
            .expect("expected retryAt");
        assert!(
            retry_at == "2h18m 后恢复" || retry_at == "2h17m 后恢复",
            "unexpected retryAt: {retry_at}"
        );
        assert_eq!(rt.snapshot().dispatches.len(), 2);

        rt.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bot_item_lifecycle_optimistic_lock_and_restart_id_allocation() {
        let dir = temp_dispatch_dir("bot-items");
        std::fs::create_dir_all(&dir).unwrap();
        let state_path = dir.join("ade-state.json");
        let config = RuntimeConfig {
            state_path: Some(state_path.clone()),
            host_managed_dispatch: true,
        };
        let mut rt = InProcessTransport::start(
            config.clone(),
            Arc::new(MockFactory {
                submitted: Arc::new(Mutex::new(Vec::new())),
                controls: None,
            }),
            || {},
        );

        // Create item
        rt.send(RuntimeCommand::CreateBotItem(BotItemRequest {
            from_bot: "bot-2".to_owned(),
            to_bot: "bot-3".to_owned(),
            worktree: Some(dir.clone()),
            branch: Some("feat/review".to_owned()),
            kind: crate::types::BotItemKind::Review,
            title: "审查 Task 16".to_owned(),
            note: "重点看乐观锁".to_owned(),
        }))
        .unwrap();

        wait_until(|| rt.snapshot().items.len() == 1);
        let snap = rt.snapshot();
        let created = &snap.items[0];
        let item_id = created.id.clone();
        assert!(item_id.starts_with("item-"));
        assert_eq!(created.version, 1);
        assert_eq!(created.status, BotItemStatus::Open);
        assert_eq!(created.verdict, None);
        assert_eq!(snap.inbox.len(), 1);
        assert_eq!(snap.inbox[0].kind, InboxKind::BotItem);
        assert!(snap.inbox[0].title.contains("[review]"));
        assert!(snap.inbox[0].title.contains("bot-2 -> bot-3"));
        assert_eq!(snap.inbox[0].summary, "审查 Task 16");
        let _ = rt.drain_events();

        // Reassign with stale expected_version should be rejected
        rt.send(RuntimeCommand::ReassignBotItem {
            id: item_id.clone(),
            to_bot: "bot-4".to_owned(),
            note: Some("stale".to_owned()),
            expected_version: 99,
        })
        .unwrap();
        let mut saw_err = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !saw_err {
            for ev in rt.drain_events() {
                if matches!(ev, RuntimeEvent::Error(RuntimeError::InvalidArgument(_))) {
                    saw_err = true;
                }
            }
            if !saw_err {
                thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(saw_err, "stale reassign must emit InvalidArgument");
        assert_eq!(rt.snapshot().items[0].to_bot, "bot-3");
        assert_eq!(rt.snapshot().items[0].version, 1);

        // Reassign with correct version succeeds
        rt.send(RuntimeCommand::ReassignBotItem {
            id: item_id.clone(),
            to_bot: "bot-4".to_owned(),
            note: Some("转交".to_owned()),
            expected_version: 1,
        })
        .unwrap();
        wait_until(|| rt.snapshot().items[0].version == 2);
        assert_eq!(rt.snapshot().items[0].to_bot, "bot-4");
        assert_eq!(rt.snapshot().items[0].note, "转交");
        assert_eq!(rt.snapshot().inbox.len(), 2);
        let _ = rt.drain_events();

        // Complete with stale expected_version should be rejected
        rt.send(RuntimeCommand::CompleteBotItem {
            id: item_id.clone(),
            verdict: Some(BotItemVerdict::Pass),
            note: "bad ver".to_owned(),
            expected_version: 1,
        })
        .unwrap();
        let mut saw_err = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !saw_err {
            for ev in rt.drain_events() {
                if matches!(ev, RuntimeEvent::Error(RuntimeError::InvalidArgument(_))) {
                    saw_err = true;
                }
            }
            if !saw_err {
                thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(saw_err, "stale complete must emit InvalidArgument");
        assert_eq!(rt.snapshot().items[0].status, BotItemStatus::Open);

        // Complete with correct version succeeds and does NOT create a new BotItem
        rt.send(RuntimeCommand::CompleteBotItem {
            id: item_id.clone(),
            verdict: Some(BotItemVerdict::Pass),
            note: "LGTM".to_owned(),
            expected_version: 2,
        })
        .unwrap();
        wait_until(|| rt.snapshot().items[0].status == BotItemStatus::Done);
        let snap = rt.snapshot();
        assert_eq!(snap.items.len(), 1);
        assert_eq!(snap.items[0].version, 3);
        assert_eq!(snap.items[0].verdict, Some(BotItemVerdict::Pass));
        assert_eq!(snap.items[0].note, "LGTM");
        assert_eq!(snap.inbox.len(), 3);
        assert_eq!(snap.inbox[0].kind, InboxKind::BotItem);
        assert!(snap.inbox[0].title.contains("pass"));
        assert!(snap.inbox[0].title.contains("bot-4 -> bot-2"));
        let _ = rt.drain_events();

        // Completing or reassigning an already Done item is rejected
        rt.send(RuntimeCommand::CompleteBotItem {
            id: item_id.clone(),
            verdict: Some(BotItemVerdict::Reject),
            note: "again".to_owned(),
            expected_version: 3,
        })
        .unwrap();
        let mut saw_err = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !saw_err {
            for ev in rt.drain_events() {
                if matches!(ev, RuntimeEvent::Error(RuntimeError::InvalidArgument(_))) {
                    saw_err = true;
                }
            }
            if !saw_err {
                thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(saw_err, "done item complete must be rejected");
        assert_eq!(rt.snapshot().items[0].verdict, Some(BotItemVerdict::Pass));
        let _ = rt.drain_events();

        rt.send(RuntimeCommand::ReassignBotItem {
            id: item_id.clone(),
            to_bot: "bot-5".to_owned(),
            note: None,
            expected_version: 3,
        })
        .unwrap();
        let mut saw_err = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !saw_err {
            for ev in rt.drain_events() {
                if matches!(ev, RuntimeEvent::Error(RuntimeError::InvalidArgument(_))) {
                    saw_err = true;
                }
            }
            if !saw_err {
                thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(saw_err, "done item reassign must be rejected");
        assert_eq!(rt.snapshot().items[0].to_bot, "bot-4");

        rt.shutdown();

        // Restart from persisted state and confirm next allocated item ID does not collide
        let mut rt2 = InProcessTransport::start(
            config,
            Arc::new(MockFactory {
                submitted: Arc::new(Mutex::new(Vec::new())),
                controls: None,
            }),
            || {},
        );
        rt2.send(RuntimeCommand::CreateBotItem(BotItemRequest {
            from_bot: "bot-2".to_owned(),
            to_bot: "bot-3".to_owned(),
            worktree: None,
            branch: None,
            kind: crate::types::BotItemKind::Task,
            title: "第二单".to_owned(),
            note: String::new(),
        }))
        .unwrap();
        wait_until(|| rt2.snapshot().items.len() == 2);
        let ids: Vec<String> = rt2.snapshot().items.iter().map(|i| i.id.clone()).collect();
        assert_ne!(ids[0], ids[1]);
        assert!(ids.iter().any(|id| id == &item_id));
        rt2.shutdown();

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_agent_quotas_keeps_latest_updated_at() {
        let make_snap = |backend: Backend, updated_at: u64, remaining_pct: f64| {
            crate::quota::AgentQuotaSnapshot {
                backend,
                tier: None,
                buckets: vec![crate::quota::QuotaBucket {
                    group: backend.name().to_owned(),
                    label: "5h".to_owned(),
                    window_minutes: 300,
                    remaining_pct,
                    resets_at: Some(updated_at + 3_600),
                    note: None,
                }],
                updated_at,
                error: None,
            }
        };

        let mut quotas = Vec::new();
        merge_agent_quotas(
            &mut quotas,
            vec![
                make_snap(Backend::Antigravity, 200, 40.0),
                make_snap(Backend::Codex, 150, 80.0),
            ],
        );

        // 更旧时间戳（100 < 200）不应覆盖 Antigravity 的新快照，Codex 不受影响。
        merge_agent_quotas(&mut quotas, vec![make_snap(Backend::Antigravity, 100, 0.0)]);
        let agy = quotas
            .iter()
            .find(|q| q.backend == Backend::Antigravity)
            .expect("agy snapshot");
        assert_eq!(agy.updated_at, 200);
        assert_eq!(agy.buckets[0].remaining_pct, 40.0);

        // 更新时间戳（300 >= 200）应替换 Antigravity。
        merge_agent_quotas(
            &mut quotas,
            vec![make_snap(Backend::Antigravity, 300, 55.0)],
        );
        let agy = quotas
            .iter()
            .find(|q| q.backend == Backend::Antigravity)
            .expect("agy snapshot");
        assert_eq!(agy.updated_at, 300);
        assert_eq!(agy.buckets[0].remaining_pct, 55.0);

        // 同时间戳（300 == 300）允许覆盖；另一个后端 Codex 保持不变。
        merge_agent_quotas(
            &mut quotas,
            vec![make_snap(Backend::Antigravity, 300, 62.0)],
        );
        let agy = quotas
            .iter()
            .find(|q| q.backend == Backend::Antigravity)
            .expect("agy snapshot");
        assert_eq!(agy.updated_at, 300);
        assert_eq!(agy.buckets[0].remaining_pct, 62.0);

        let codex = quotas
            .iter()
            .find(|q| q.backend == Backend::Codex)
            .expect("codex snapshot");
        assert_eq!(codex.updated_at, 150);
        assert_eq!(codex.buckets[0].remaining_pct, 80.0);
    }
    struct ScheduleFixture {
        engine: Engine,
        dir: PathBuf,
        submitted: Arc<Mutex<Vec<(PathBuf, String)>>>,
        events: Receiver<RuntimeEvent>,
    }
    impl Drop for ScheduleFixture {
        fn drop(&mut self) {
            self.engine.conns.clear();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
    fn schedule_engine(
        config: RuntimeConfig,
        factory: Arc<dyn ProviderFactory>,
    ) -> (Engine, Receiver<RuntimeEvent>) {
        let (tx, _) = mpsc::channel();
        let (events_tx, events) = mpsc::channel();
        (
            Engine::new(
                config,
                factory,
                tx,
                events_tx,
                Arc::new(Mutex::new(Vec::new())),
                Arc::new(Mutex::new(RuntimeSnapshot::default())),
                Arc::new(|| {}),
            ),
            events,
        )
    }
    fn schedule_fixture(host: bool) -> ScheduleFixture {
        let dir = std::env::temp_dir().join(format!(
            "winc-schedule-engine-{}-{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut state = PersistedState::default();
        state.ui.bots_root = Some(dir.join("bots"));
        state.bots.push(crate::types::BotRecord {
            id: "bot-1".into(),
            name: "Bot".into(),
            avatar: None,
            color: None,
            backend: Backend::Codex,
            workspace_dir: Some(dir.join("work")),
            system_prompt: "role context from Bot".into(),
            memory_enabled: false,
            sessions: Vec::new(),
            created_at: 1,
        });
        std::fs::create_dir_all(dir.join("work")).unwrap();
        let paths =
            BotHomePaths::from_record(state.ui.bots_root.as_deref().unwrap(), &state.bots[0]);
        save_bot_schedules(
            &paths.home_dir,
            &[ScheduleRecord {
                id: "s".into(),
                title: "日报".into(),
                prompt: "schedule prompt body".into(),
                expr: "@every 1m".into(),
                enabled: true,
                missed_policy: MissedRunPolicy::RunOnce,
            }],
        )
        .unwrap();
        save_state(&dir.join("ade-state.json"), &state).unwrap();
        let submitted = Arc::new(Mutex::new(Vec::new()));
        let (engine, events) = schedule_engine(
            RuntimeConfig {
                state_path: Some(dir.join("ade-state.json")),
                host_managed_dispatch: host,
            },
            Arc::new(MockFactory {
                submitted: submitted.clone(),
                controls: None,
            }),
        );
        ScheduleFixture {
            engine,
            dir,
            submitted,
            events,
        }
    }
    #[test]
    fn maintenance_restart_and_prepare_failure() {
        use chrono::{Local, TimeZone};
        let mut f = schedule_fixture(false);
        let e = &mut f.engine;
        e.state.bots[0].memory_enabled = true;
        let mut ui = e.state.ui.clone();
        let p = &mut ui.maintenance;
        p.mode = 2;
        p.day = 1;
        p.hour = 10;
        p.minute = 15;
        p.clean = true;
        p.excluded.push("bot-1".into());
        e.handle_command(RuntimeCommand::SaveUiPreferences(ui));
        e.try_persist().unwrap();
        let (mut e, events) = schedule_engine(
            e.config.clone(),
            Arc::new(MockFactory {
                submitted: f.submitted.clone(),
                controls: None,
            }),
        );
        let paths =
            bot_home::ensure_bot_home(e.state.ui.bots_root.as_ref().unwrap(), &e.state.bots[0])
                .unwrap();
        let log = paths.home_dir.join("home.log");
        std::fs::File::create(&log)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        let now = Local
            .with_ymd_and_hms(2026, 1, 5, 10, 15, 0)
            .unwrap()
            .timestamp() as u64;
        e.maintain("bot-1", now, false);
        assert!(log.exists() && e.state.schedule_history.is_empty());
        e.state.ui.maintenance.excluded.clear();
        e.maintain("bot-1", now - 86400, false);
        e.maintain("bot-1", now - 60, false);
        assert!(e.state.schedule_history.is_empty());
        std::fs::write(&paths.memory_md, vec![b'x'; 1048577]).unwrap();
        e.maintain("bot-1", now, false);
        assert!(events.try_iter().any(|ev|matches!(ev,RuntimeEvent::ScheduleRunUpdated(r) if r.status==ScheduleRunStatus::Failed && r.summary.as_deref().unwrap_or_default().contains("可重试"))));
        std::fs::write(&paths.memory_md, "# Memory").unwrap();
        e.maintain("bot-1", now + 301, false);
        assert_eq!(
            e.state.schedule_history.last().unwrap().status,
            ScheduleRunStatus::Running
        );
        assert!(
            e.state
                .schedule_runs
                .keys()
                .all(|k| !k.contains(":@memory-"))
        );
    }
    #[test]
    fn maintenance_due_once() {
        let mut f = schedule_fixture(false);
        let e = &mut f.engine;
        e.state.bots[0].memory_enabled = true;
        let paths =
            bot_home::ensure_bot_home(e.state.ui.bots_root.as_ref().unwrap(), &e.state.bots[0])
                .unwrap();
        e.state.ui.maintenance.mode = 1;
        e.state.ui.maintenance.hour = 0;
        e.state.ui.maintenance.minute = 0;
        e.state.ui.maintenance.clean = true;
        let log = paths.home_dir.join("home-status.log");
        std::fs::File::create(&log)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        let now = 1767608100;
        e.maintain("bot-1", now, false);
        assert!(!log.exists());
        assert!(crate::maintenance::last_cleanup(&paths.home_dir).ends_with("清理 1/1"));
        assert_eq!(e.state.schedule_history.len(), 1);
        e.maintain("bot-1", now + 1, false);
        assert_eq!(e.state.schedule_history.len(), 1);
        assert!(paths.home_dir.join("memory-history").exists());
        let sid = e.state.schedule_history[0].session_id.clone().unwrap();
        finish_test_run(e, &sid, TurnStatus::Failed);
        assert_eq!(
            e.state.schedule_history[0].status,
            ScheduleRunStatus::Failed
        );
        e.maintain("bot-1", now + 901, false);
        let now = now + 901;
        assert!(
            e.state
                .schedule_runs
                .keys()
                .all(|k| !k.contains(":@memory-"))
        );
        let run = e.state.schedule_history[1].clone();
        let key = run.schedule_id.strip_prefix("@memory-").unwrap();
        std::fs::write(
            crate::maintenance::proposal(&paths.home_dir, key),
            "# Memory\n- 待确认",
        )
        .unwrap();
        finish_test_run(e, run.session_id.as_deref().unwrap(), TurnStatus::Completed);
        assert_eq!(
            e.state.schedule_history[1].status,
            ScheduleRunStatus::Succeeded
        );
        assert_eq!(
            std::fs::read_to_string(paths.memory_md).unwrap(),
            "# Memory\n- 待确认\n"
        );
        assert!(
            paths
                .home_dir
                .join(format!("memory-history/{}.done", &key[..8]))
                .exists()
        );
        e.maintain("bot-1", now, false);
        assert_eq!(e.state.schedule_history.len(), 2);
    }
    fn trigger_manual(engine: &mut Engine) {
        engine.handle_command(RuntimeCommand::RunScheduleNow {
            bot_id: "bot-1".into(),
            schedule_id: "s".into(),
        });
    }
    fn finish_test_run(engine: &mut Engine, session: &str, status: TurnStatus) {
        engine.apply_agent_event(
            session,
            AgentEvent::TurnEnded(
                TurnKey {
                    session: "provider".into(),
                    turn: "t-1".into(),
                },
                status,
            ),
        );
    }

    // A directory at the destination reliably rejects atomic replacement on every platform.
    fn block_state_file(f: &ScheduleFixture) -> PathBuf {
        let path = f.engine.config.state_path.as_ref().unwrap();
        let backup = path.with_extension("backup");
        std::fs::rename(path, &backup).unwrap();
        std::fs::create_dir(path).unwrap();
        backup
    }

    fn restore_state_file(f: &ScheduleFixture, backup: PathBuf) {
        let path = f.engine.config.state_path.as_ref().unwrap();
        std::fs::remove_dir(path).unwrap();
        std::fs::rename(backup, path).unwrap();
    }

    #[test]
    fn schedule_start_persistence_failure_rolls_back_before_connect_and_retries_once() {
        for manual in [false, true] {
            let mut f = schedule_fixture(false);
            let controls = Arc::new(Mutex::new(Vec::new()));
            f.engine.factory = Arc::new(MockFactory {
                submitted: f.submitted.clone(),
                controls: Some(controls.clone()),
            });
            let now = now_secs();
            let key = schedule_run_key("bot-1", "s");
            f.engine
                .state
                .schedule_runs
                .get_mut(&key)
                .unwrap()
                .next_run_at = Some(now);
            f.engine.persist();
            let previous = f.engine.state.clone();
            let backup = block_state_file(&f);
            f.events.try_iter().for_each(drop);
            if manual {
                trigger_manual(&mut f.engine);
            } else {
                f.engine.poll_schedules(now);
            }
            assert_eq!(f.engine.state, previous);
            assert!(f.engine.conns.is_empty());
            assert!(
                controls.lock().unwrap().is_empty(),
                "connect must not be called"
            );
            assert!(f.submitted.lock().unwrap().is_empty());
            assert!(f.engine.dirty);
            let events: Vec<_> = f.events.try_iter().collect();
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, RuntimeEvent::Error(RuntimeError::Persistence(_))))
            );
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, RuntimeEvent::ScheduleRunUpdated(_)))
            );
            assert_eq!(
                load_state(&backup).unwrap().schedule_history,
                previous.schedule_history
            );
            restore_state_file(&f, backup);
            if manual {
                trigger_manual(&mut f.engine);
            } else {
                f.engine.poll_schedules(now);
            }
            // Ready is injected only after checking that exactly one connection was created.
            assert_eq!(controls.lock().unwrap().len(), 1);
            controls.lock().unwrap()[0].push(AgentEvent::Ready {
                login_required: false,
            });
            let session = f.engine.state.sessions[0].id.clone();
            f.engine.drain_session(&session);
            f.engine.drain_session(&session);
            let submitted = f.submitted.lock().unwrap();
            assert_eq!(
                submitted
                    .iter()
                    .filter(|(_, cmd)| cmd == "NewSession")
                    .count(),
                1
            );
            assert_eq!(
                submitted
                    .iter()
                    .filter(|(_, cmd)| cmd.starts_with("Send:"))
                    .count(),
                1
            );
            assert_eq!(f.engine.state.schedule_history.len(), 1);
            if manual {
                assert_eq!(f.engine.state.schedule_runs[&key].next_run_at, Some(now));
            } else {
                assert!(f.engine.state.schedule_runs[&key].next_run_at.unwrap() > now);
            }
        }
    }

    #[test]
    fn schedule_finish_persistence_failure_retries_without_publishing_terminal_state() {
        for success in [false, true] {
            let mut f = schedule_fixture(false);
            trigger_manual(&mut f.engine);
            let session = f.engine.state.sessions[0].id.clone();
            let previous = f.engine.state.clone();
            let backup = block_state_file(&f);
            f.events.try_iter().for_each(drop);
            assert!(
                f.engine
                    .finish_schedule(&session, success, Some("test"), "result".into())
            );
            assert!(!f.engine.conns.contains_key(&session));
            assert_eq!(f.engine.state, previous);
            assert!(f.engine.dirty);
            let events: Vec<_> = f.events.try_iter().collect();
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, RuntimeEvent::Error(RuntimeError::Persistence(_))))
            );
            assert!(!events.iter().any(|e| matches!(
                e,
                RuntimeEvent::ScheduleRunUpdated(_) | RuntimeEvent::StateChanged
            )));
            assert_eq!(
                f.engine.snapshot.lock().unwrap().schedule_history[0].status,
                ScheduleRunStatus::Running
            );
            restore_state_file(&f, backup);
            f.engine.persist();
            assert!(f.engine.pending_schedule_finishes.is_empty());
            assert!(!f.engine.dirty);
            let expected = if success {
                ScheduleRunStatus::Succeeded
            } else {
                ScheduleRunStatus::Failed
            };
            assert_eq!(f.engine.state.schedule_history[0].status, expected);
            assert_eq!(
                load_state(f.engine.config.state_path.as_ref().unwrap())
                    .unwrap()
                    .schedule_history[0]
                    .status,
                expected
            );
            let events: Vec<_> = f.events.try_iter().collect();
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(e, RuntimeEvent::ScheduleRunUpdated(_)))
                    .count(),
                1
            );
            assert_eq!(
                f.engine
                    .state
                    .inbox
                    .iter()
                    .filter(|i| i.session_id == session
                        && matches!(i.kind, InboxKind::TurnCompleted | InboxKind::TurnFailed))
                    .count(),
                1
            );
            f.engine.persist();
            assert!(
                !f.events
                    .try_iter()
                    .any(|e| matches!(e, RuntimeEvent::ScheduleRunUpdated(_)))
            );
        }
    }

    #[test]
    fn ordinary_persistence_failure_keeps_dirty_until_recovery() {
        let mut f = schedule_fixture(false);
        let backup = block_state_file(&f);
        f.engine.dirty = false;
        f.engine.persist();
        assert!(f.engine.dirty);
        restore_state_file(&f, backup);
        f.engine.persist();
        assert!(!f.engine.dirty);
    }

    #[test]
    fn close_after_failed_terminal_save_preserves_first_outcome_and_cleans_inbox() {
        let mut f = schedule_fixture(false);
        trigger_manual(&mut f.engine);
        let session = f.engine.state.sessions[0].id.clone();
        let backup = block_state_file(&f);
        f.engine
            .finish_schedule(&session, true, None, "first result".into());
        f.engine
            .finish_schedule(&session, false, Some("disconnected"), "late failure".into());
        f.engine.close_session(&session);
        assert!(f.engine.pending_session_closes.contains(&session));
        restore_state_file(&f, backup);
        f.engine.persist();
        assert!(f.engine.pending_session_closes.is_empty());
        assert!(f.engine.pending_schedule_finishes.is_empty());
        assert!(!f.engine.state.sessions.iter().any(|s| s.id == session));
        assert!(!f.engine.state.inbox.iter().any(|i| i.session_id == session));
        let run = &f.engine.state.schedule_history[0];
        assert_eq!(run.status, ScheduleRunStatus::Succeeded);
        assert_eq!(run.summary.as_deref(), Some("first result"));
        let disk = load_state(f.engine.config.state_path.as_ref().unwrap()).unwrap();
        assert_eq!(disk.schedule_history, f.engine.state.schedule_history);
        assert!(!disk.inbox.iter().any(|i| i.session_id == session));
    }

    #[test]
    fn closing_schedule_sessions_removes_inbox_and_is_idempotent_even_after_write_failure() {
        for completed in [false, true] {
            for blocked in [false, true] {
                let mut f = schedule_fixture(false);
                trigger_manual(&mut f.engine);
                let session = f.engine.state.sessions[0].id.clone();
                if completed {
                    finish_test_run(&mut f.engine, &session, TurnStatus::Completed);
                }
                let backup = blocked.then(|| block_state_file(&f));
                f.engine.close_session(&session);
                if let Some(backup) = backup {
                    restore_state_file(&f, backup);
                    f.engine.persist();
                }
                f.engine.persist();
                assert!(!f.engine.state.sessions.iter().any(|s| s.id == session));
                assert!(!f.engine.state.inbox.iter().any(|i| i.session_id == session));
                let run = &f.engine.state.schedule_history[0];
                assert_eq!(
                    run.status,
                    if completed {
                        ScheduleRunStatus::Succeeded
                    } else {
                        ScheduleRunStatus::Failed
                    }
                );
                if !completed {
                    assert_eq!(run.error_code.as_deref(), Some("session_closed"));
                }
                let previous = f.engine.state.clone();
                f.engine.close_session(&session);
                assert_eq!(f.engine.state, previous);
                let disk = load_state(f.engine.config.state_path.as_ref().unwrap()).unwrap();
                assert!(!disk.sessions.iter().any(|s| s.id == session));
                assert!(!disk.inbox.iter().any(|i| i.session_id == session));
            }
        }
    }

    #[test]
    fn manual_run_notifies_external_schedule_changes_including_deleted_target() {
        for deleted in [false, true] {
            let mut f = schedule_fixture(false);
            let paths = f.engine.schedule_paths("bot-1").unwrap();
            let mut schedules = load_bot_schedules(&paths.home_dir);
            if deleted {
                schedules.clear();
            } else {
                schedules[0].title = "external title".into();
                schedules[0].expr = "@every 2m".into();
            }
            save_bot_schedules(&paths.home_dir, &schedules).unwrap();
            let next = f.engine.state.schedule_runs[&schedule_run_key("bot-1", "s")].next_run_at;
            f.events.try_iter().for_each(drop);
            trigger_manual(&mut f.engine);
            assert!(
                f.events
                    .try_iter()
                    .any(|e| matches!(e, RuntimeEvent::SchedulesChanged))
            );
            assert_eq!(f.engine.schedule_cache["bot-1"], schedules);
            assert_eq!(
                f.engine.state.schedule_runs[&schedule_run_key("bot-1", "s")].next_run_at,
                next
            );
            if deleted {
                assert!(f.engine.state.schedule_history.is_empty());
            } else {
                assert_eq!(
                    f.engine.state.schedule_history[0].schedule_title,
                    "external title"
                );
            }
        }
    }

    #[test]
    fn schedules_execute_structured_protocol_in_both_host_modes_and_report_terminal_state() {
        for host in [false, true] {
            for status in [
                TurnStatus::Completed,
                TurnStatus::Failed,
                TurnStatus::Interrupted,
            ] {
                let mut f = schedule_fixture(host);
                let key = schedule_run_key("bot-1", "s");
                let now = now_secs();
                f.engine
                    .state
                    .schedule_runs
                    .get_mut(&key)
                    .unwrap()
                    .next_run_at = Some(now - 1);
                f.engine.poll_schedules(now);
                assert_eq!(f.engine.state.sessions.len(), 1);
                let sid = f.engine.state.sessions[0].id.clone();
                f.engine.drain_session(&sid);
                let submitted = f.submitted.lock().unwrap().clone();
                assert_eq!(submitted[0].1, "NewSession");
                assert_eq!(submitted[0].0, f.dir.join("work"));
                assert!(submitted[1].1.starts_with("Send:"));
                assert!(submitted[1].1.contains("role context from Bot"));
                assert!(submitted[1].1.contains("schedule prompt body"));
                assert_eq!(
                    f.engine.state.schedule_history[0].status,
                    ScheduleRunStatus::Running
                );
                assert_eq!(
                    f.engine.state.schedule_runs[&key].last_status.as_deref(),
                    Some("running")
                );
                assert!(f.engine.state.schedule_runs[&key].next_run_at.unwrap() > now);
                let disk = load_state(&f.dir.join("ade-state.json")).unwrap();
                assert_eq!(disk.schedule_history[0].status, ScheduleRunStatus::Running);
                assert!(disk.schedule_runs[&key].next_run_at.unwrap() > now);
                f.events.try_iter().for_each(drop);
                assert!(f.engine.conns.contains_key(&sid));
                finish_test_run(&mut f.engine, &sid, status);
                assert!(!f.engine.conns.contains_key(&sid));
                assert_eq!(f.engine.state.sessions[0].status, SessionStatus::Idle);
                assert!(f.engine.state.sessions[0].provider_session_id.is_some());
                let expected = if status == TurnStatus::Completed {
                    ScheduleRunStatus::Succeeded
                } else {
                    ScheduleRunStatus::Failed
                };
                assert_eq!(f.engine.state.schedule_history[0].status, expected);
                assert!(f.engine.state.schedule_history[0].finished_at.is_some());
                assert_eq!(
                    f.engine.state.schedule_runs[&key].last_status.as_deref(),
                    Some(expected.as_key())
                );
                let notifications: Vec<_> = f
                    .engine
                    .state
                    .inbox
                    .iter()
                    .filter(|i| matches!(i.kind, InboxKind::TurnCompleted | InboxKind::TurnFailed))
                    .collect();
                assert_eq!(notifications.len(), 1);
                assert!(notifications[0].title.starts_with("[计划]"));
                let events: Vec<_> = f.events.try_iter().collect();
                assert!(events.iter().any(
                    |e| matches!(e, RuntimeEvent::ScheduleRunUpdated(r) if r.status == expected)
                ));
                finish_test_run(&mut f.engine, &sid, status);
                f.engine
                    .apply_agent_event(&sid, AgentEvent::Disconnected(winc_agent::Failure::Exited));
                assert_eq!(
                    f.engine
                        .state
                        .inbox
                        .iter()
                        .filter(|i| matches!(
                            i.kind,
                            InboxKind::TurnCompleted | InboxKind::TurnFailed
                        ))
                        .count(),
                    1
                );
                f.engine.persist();
                let disk = load_state(&f.dir.join("ade-state.json")).unwrap();
                assert_eq!(disk.schedule_history, f.engine.state.schedule_history);
            }
        }
    }

    #[test]
    fn scheduled_runs_release_providers_and_resume_only_on_follow_up() {
        let mut f = schedule_fixture(true);
        for _ in 0..10 {
            trigger_manual(&mut f.engine);
            let sid = f.engine.state.sessions.last().unwrap().id.clone();
            f.engine.drain_session(&sid);
            assert_eq!(f.engine.conns.len(), 1);
            assert_eq!(f.engine.approvals.len(), 1);
            assert_eq!(f.engine.elicitations.len(), 1);
            finish_test_run(&mut f.engine, &sid, TurnStatus::Completed);
            assert!(f.engine.conns.is_empty());
            assert!(f.engine.approvals.is_empty());
            assert!(f.engine.elicitations.is_empty());
            assert!(f.engine.state.inbox.iter().all(|i| i.request_id.is_none()));
        }
        let sid = f.engine.state.sessions[0].id.clone();
        assert!(!f.engine.transcripts[&sid].is_empty());
        f.engine.send_prompt(
            &sid,
            "continue".into(),
            None,
            None,
            Default::default(),
            false,
        );
        f.engine.drain_session(&sid);
        let log = f.submitted.lock().unwrap();
        assert_eq!(log[log.len() - 2].1, "Resume");
        assert_eq!(log.last().unwrap().1, "Send:continue");
        assert_eq!(f.engine.conns.len(), 1);
    }

    #[test]
    fn schedule_approval_updates_and_expiry_do_not_spawn_or_duplicate_requests() {
        let mut f = schedule_fixture(false);
        trigger_manual(&mut f.engine);
        let sid = f.engine.state.sessions[0].id.clone();
        f.engine.drain_session(&sid);
        let request = f.engine.state.sessions[0].pending_approvals[0];
        f.engine.apply_agent_event(
            &sid,
            AgentEvent::Approval(Approval {
                id: 1,
                turn: TurnKey {
                    session: "provider".into(),
                    turn: "t-1".into(),
                },
                item: "i-1".into(),
                kind: ApprovalKind::Files,
                details: "updated patch".into(),
                command: None,
                reviewable: true,
                decisions: vec![ApprovalDecision::Decline],
            }),
        );
        assert_eq!(f.engine.state.sessions[0].pending_approvals, [request]);
        assert_eq!(
            f.engine
                .state
                .inbox
                .iter()
                .find(|i| i.request_id == Some(request))
                .unwrap()
                .summary,
            "updated patch"
        );
        trigger_manual(&mut f.engine);
        assert_eq!(f.engine.state.sessions.len(), 1);
        f.engine
            .apply_agent_event(&sid, AgentEvent::ApprovalExpired(1));
        assert!(f.engine.approvals.is_empty());
        assert!(f.engine.state.sessions[0].pending_approvals.is_empty());
        assert_eq!(f.engine.conns.len(), 1);
        finish_test_run(&mut f.engine, &sid, TurnStatus::Interrupted);
        assert!(f.engine.conns.is_empty());
    }

    #[test]
    fn schedule_busy_guard_preserves_manual_timer_slot_and_advances_scheduled_slot() {
        let mut f = schedule_fixture(true);
        let key = schedule_run_key("bot-1", "s");
        let original = f.engine.state.schedule_runs[&key].next_run_at;
        trigger_manual(&mut f.engine);
        assert_eq!(f.engine.state.schedule_runs[&key].next_run_at, original);
        trigger_manual(&mut f.engine);
        assert_eq!(
            f.engine.state.schedule_history[1].status,
            ScheduleRunStatus::SkippedBusy
        );
        assert_eq!(
            f.engine.state.schedule_history[1].trigger,
            ScheduleTriggerKind::Manual
        );
        assert_eq!(f.engine.state.sessions.len(), 1);
        assert_eq!(f.engine.state.schedule_runs[&key].next_run_at, original);
        let now = now_secs();
        f.engine
            .state
            .schedule_runs
            .get_mut(&key)
            .unwrap()
            .next_run_at = Some(now);
        f.engine.poll_schedules(now);
        assert_eq!(
            f.engine.state.schedule_history[2].status,
            ScheduleRunStatus::SkippedBusy
        );
        assert_eq!(
            f.engine.state.schedule_history[2].trigger,
            ScheduleTriggerKind::Scheduled
        );
        assert!(f.engine.state.schedule_runs[&key].next_run_at.unwrap() > now);
        assert_eq!(f.engine.state.sessions.len(), 1);
        assert_eq!(
            f.submitted
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, c)| c == "NewSession")
                .count(),
            1
        );
        assert!(
            f.engine.state.schedule_history[1..]
                .iter()
                .all(|r| r.finished_at.is_some() && r.session_id.is_none())
        );
    }

    #[test]
    fn manual_execution_of_disabled_schedule_and_definition_edits_preserve_history() {
        let mut f = schedule_fixture(false);
        let key = schedule_run_key("bot-1", "s");
        f.engine.edit_schedule("bot-1", "s", false);
        assert!(!f.engine.schedule_cache["bot-1"][0].enabled);
        assert_eq!(f.engine.state.schedule_runs[&key].next_run_at, None);
        trigger_manual(&mut f.engine);
        assert_eq!(f.engine.state.schedule_runs[&key].next_run_at, None);
        let sid = f.engine.state.sessions[0].id.clone();
        f.engine.edit_schedule("bot-1", "s", false);
        assert!(f.engine.state.schedule_runs[&key].next_run_at.unwrap() > now_secs());
        f.engine.handle_command(RuntimeCommand::DeleteSchedule {
            bot_id: "bot-1".into(),
            schedule_id: "s".into(),
        });
        assert!(!f.engine.state.schedule_runs.contains_key(&key));
        assert!(f.engine.schedule_cache["bot-1"].is_empty());
        assert!(load_bot_schedules(&f.engine.schedule_paths("bot-1").unwrap().home_dir).is_empty());
        assert_eq!(f.engine.state.sessions.len(), 1);
        assert_eq!(f.engine.state.schedule_history.len(), 1);
        finish_test_run(&mut f.engine, &sid, TurnStatus::Completed);
        assert!(!f.engine.state.schedule_runs.contains_key(&key));
        assert_eq!(
            f.engine.state.schedule_history[0].status,
            ScheduleRunStatus::Succeeded
        );
    }

    #[test]
    fn schedule_restart_recovery_and_shutdown_close_active_history_and_advance_ids() {
        let mut f = schedule_fixture(false);
        trigger_manual(&mut f.engine);
        let run_id = f.engine.state.schedule_history[0].id.clone();
        let (recovered, _) = schedule_engine(
            f.engine.config.clone(),
            Arc::new(MockFactory {
                submitted: f.submitted.clone(),
                controls: None,
            }),
        );
        assert_eq!(
            recovered.state.schedule_history[0].status,
            ScheduleRunStatus::Failed
        );
        assert_eq!(
            recovered.state.schedule_history[0].error_code.as_deref(),
            Some("interrupted")
        );
        assert_eq!(
            recovered.state.schedule_history[0].summary.as_deref(),
            Some("进程重启中断")
        );
        assert_eq!(
            recovered.state.schedule_runs[&schedule_run_key("bot-1", "s")]
                .last_status
                .as_deref(),
            Some("failed")
        );
        assert!(recovered.state.schedule_history[0].finished_at.is_some());
        let session = recovered.state.schedule_history[0]
            .session_id
            .as_ref()
            .unwrap();
        let record = recovered
            .state
            .sessions
            .iter()
            .find(|s| &s.id == session)
            .unwrap();
        assert_eq!(record.last_turn_status, Some(TurnStatus::Failed));
        assert_eq!(record.last_error.as_deref(), Some("进程重启中断"));
        assert_eq!(record.status, SessionStatus::Idle);
        assert_eq!(
            recovered
                .state
                .inbox
                .iter()
                .filter(|i| &i.session_id == session && i.kind == InboxKind::TurnFailed)
                .count(),
            1
        );
        let (again, _) = schedule_engine(recovered.config.clone(), recovered.factory.clone());
        assert_eq!(again.state.inbox, recovered.state.inbox);
        let mut recovered = recovered;
        trigger_manual(&mut recovered);
        assert_ne!(recovered.state.schedule_history[1].id, run_id);
        recovered.shutdown_all();
        assert_eq!(
            recovered.state.schedule_history[1].error_code.as_deref(),
            Some("shutdown")
        );
        let mut state = PersistedState::default();
        let mut run = recovered.state.schedule_history[0].clone();
        run.id = "sched-run-9999".into();
        state.schedule_history.push(run);
        assert_eq!(next_id_from_state(&state), 10000);
    }

    #[test]
    fn reload_initializes_without_backfill_preserves_existing_cursor_and_skips_missed_runs() {
        let mut f = schedule_fixture(false);
        let key = schedule_run_key("bot-1", "s");
        assert!(f.engine.state.schedule_history.is_empty());
        let next = f.engine.state.schedule_runs[&key].next_run_at;
        f.engine.handle_command(RuntimeCommand::ReloadSchedules);
        assert_eq!(f.engine.state.schedule_runs[&key].next_run_at, next);
        let paths = f.engine.schedule_paths("bot-1").unwrap();
        let mut schedules = load_bot_schedules(&paths.home_dir);
        schedules[0].missed_policy = MissedRunPolicy::Skip;
        save_bot_schedules(&paths.home_dir, &schedules).unwrap();
        let now = now_secs();
        f.engine
            .state
            .schedule_runs
            .get_mut(&key)
            .unwrap()
            .next_run_at = Some(now - 121);
        f.engine.poll_schedules(now);
        assert!(f.engine.state.schedule_history.is_empty());
        assert!(f.engine.state.schedule_runs[&key].next_run_at.unwrap() > now);
        f.engine
            .state
            .schedule_runs
            .get_mut(&key)
            .unwrap()
            .next_run_at = Some(now - 120);
        f.engine.poll_schedules(now);
        assert_eq!(f.engine.state.schedule_history.len(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn schedule_definition_write_failure_leaves_cache_and_cursor_unchanged() {
        use std::os::windows::fs::OpenOptionsExt;
        let mut f = schedule_fixture(false);
        let path = f
            .engine
            .schedule_paths("bot-1")
            .unwrap()
            .home_dir
            .join("schedules.json");
        // Allow reading but deny renaming/deleting the destination of the atomic replacement.
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(&path)
            .unwrap();
        let cache = f.engine.schedule_cache.clone();
        let runs = f.engine.state.schedule_runs.clone();
        for delete in [false, true] {
            f.events.try_iter().for_each(drop);
            f.engine.edit_schedule("bot-1", "s", delete);
            assert_eq!(f.engine.schedule_cache, cache);
            assert_eq!(f.engine.state.schedule_runs, runs);
            assert!(
                f.events
                    .try_iter()
                    .any(|e| matches!(e, RuntimeEvent::Error(RuntimeError::Persistence(_))))
            );
        }
        drop(lock);
    }

    struct ScheduleConnectFailure;
    impl ProviderFactory for ScheduleConnectFailure {
        fn connect(
            &self,
            _: Backend,
            _: PathBuf,
            _: Arc<dyn Fn() + Send + Sync>,
        ) -> std::io::Result<Box<dyn AgentProvider>> {
            Err(std::io::Error::other("test connect failure"))
        }
    }
    #[test]
    fn schedule_connect_and_provider_failures_close_once_without_freezing_cursor() {
        let mut f = schedule_fixture(true);
        f.engine.factory = Arc::new(ScheduleConnectFailure);
        let now = now_secs();
        let key = schedule_run_key("bot-1", "s");
        f.engine
            .state
            .schedule_runs
            .get_mut(&key)
            .unwrap()
            .next_run_at = Some(now);
        f.engine.poll_schedules(now);
        assert_eq!(
            f.engine.state.schedule_history[0].error_code.as_deref(),
            Some("connect_failed")
        );
        assert_eq!(
            f.engine.state.sessions[0].status,
            SessionStatus::Disconnected
        );
        assert!(f.engine.state.schedule_runs[&key].next_run_at.unwrap() > now);
        assert_eq!(f.engine.state.inbox.len(), 1);
        for failure in [
            AgentEvent::RequestFailed(1, winc_agent::Failure::Exited),
            AgentEvent::Disconnected(winc_agent::Failure::Exited),
        ] {
            f.engine.factory = Arc::new(MockFactory {
                submitted: f.submitted.clone(),
                controls: None,
            });
            trigger_manual(&mut f.engine);
            let sid = f.engine.state.sessions.last().unwrap().id.clone();
            f.engine.apply_agent_event(&sid, failure);
            assert_eq!(
                f.engine.state.schedule_history.last().unwrap().status,
                ScheduleRunStatus::Failed
            );
            let before = f.engine.state.inbox.len();
            f.engine
                .apply_agent_event(&sid, AgentEvent::Disconnected(winc_agent::Failure::Exited));
            assert_eq!(f.engine.state.inbox.len(), before);
        }
    }

    #[test]
    fn schedule_history_trimming_keeps_running_records_and_removes_oldest_finished() {
        let mut f = schedule_fixture(false);
        trigger_manual(&mut f.engine);
        let active = f.engine.state.schedule_history[0].clone();
        for n in 0..MAX_SCHEDULE_HISTORY + 5 {
            let mut run = active.clone();
            run.id = format!("old-{n}");
            run.started_at = n as u64;
            run.status = ScheduleRunStatus::Succeeded;
            f.engine.state.schedule_history.push(run);
        }
        f.engine.trim_schedule_history();
        assert_eq!(f.engine.state.schedule_history.len(), MAX_SCHEDULE_HISTORY);
        assert_eq!(f.engine.state.schedule_history[0], active);
        assert!(
            !f.engine
                .state
                .schedule_history
                .iter()
                .any(|r| r.id == "old-0")
        );
        for n in 0..MAX_SCHEDULE_HISTORY {
            let mut run = active.clone();
            run.id = format!("active-{n}");
            f.engine.state.schedule_history.push(run);
        }
        f.engine.trim_schedule_history();
        assert_eq!(
            f.engine.state.schedule_history.len(),
            MAX_SCHEDULE_HISTORY + 1
        );
        assert!(
            f.engine
                .state
                .schedule_history
                .iter()
                .all(|r| r.status == ScheduleRunStatus::Running)
        );
    }
    #[test]
    fn schedule_waits_for_ready_and_session_open_before_sending_brief() {
        for host in [false, true] {
            let mut f = schedule_fixture(host);
            let controls = Arc::new(Mutex::new(Vec::new()));
            f.engine.factory = Arc::new(MockFactory {
                submitted: f.submitted.clone(),
                controls: Some(controls.clone()),
            });
            trigger_manual(&mut f.engine);
            let sid = f.engine.state.sessions[0].id.clone();
            assert!(f.submitted.lock().unwrap().is_empty());
            let ctl = controls.lock().unwrap()[0].clone();
            ctl.push(AgentEvent::Ready {
                login_required: false,
            });
            f.engine.drain_session(&sid);
            assert_eq!(f.submitted.lock().unwrap().len(), 1);
            assert_eq!(f.submitted.lock().unwrap()[0].1, "NewSession");
            f.engine.drain_session(&sid);
            assert!(f.submitted.lock().unwrap()[1].1.contains("Send:"));
        }
    }

    struct ScheduleSubmitFailureFactory {
        fail_send: bool,
    }
    struct ScheduleSubmitFailureProvider {
        fail_send: bool,
        queue: VecDeque<AgentEvent>,
    }
    impl AgentProvider for ScheduleSubmitFailureProvider {
        fn submit(&mut self, command: AgentCommand) -> Result<u64, SubmitError> {
            if self.fail_send
                && matches!(command, AgentCommand::NewSession | AgentCommand::NewBotSession(..))
            {
                self.queue.push_back(AgentEvent::SessionOpened(
                    1,
                    Session {
                        id: "provider".into(),
                        cwd: PathBuf::new(),
                        title: String::new(),
                        model: None,
                        effort: None,
                        updated_at: None,
                    },
                    Vec::new(),
                    None,
                ));
                Ok(1)
            } else {
                Err(SubmitError::Disconnected)
            }
        }
        fn drain(&mut self) -> Vec<AgentEvent> {
            self.queue.drain(..).collect()
        }
    }
    impl ProviderFactory for ScheduleSubmitFailureFactory {
        fn connect(
            &self,
            _: Backend,
            _: PathBuf,
            _: Arc<dyn Fn() + Send + Sync>,
        ) -> std::io::Result<Box<dyn AgentProvider>> {
            Ok(Box::new(ScheduleSubmitFailureProvider {
                fail_send: self.fail_send,
                queue: VecDeque::from([AgentEvent::Ready {
                    login_required: false,
                }]),
            }))
        }
    }
    #[test]
    fn schedule_handshake_and_send_rejection_are_terminal_failures() {
        for fail_send in [false, true] {
            let mut f = schedule_fixture(true);
            f.engine.factory = Arc::new(ScheduleSubmitFailureFactory { fail_send });
            trigger_manual(&mut f.engine);
            let sid = f.engine.state.sessions[0].id.clone();
            f.engine.drain_session(&sid);
            assert_eq!(
                f.engine.state.schedule_history[0].status,
                ScheduleRunStatus::Failed
            );
            assert_eq!(
                f.engine.state.schedule_history[0].error_code.as_deref(),
                Some(if fail_send {
                    "send_failed"
                } else {
                    "provider_failed"
                })
            );
            assert_eq!(
                f.engine
                    .state
                    .inbox
                    .iter()
                    .filter(|i| i.kind == InboxKind::TurnFailed)
                    .count(),
                1
            );
        }
    }

    type RecordedConnects = Arc<Mutex<Vec<(Backend, PathBuf, bool)>>>;
    type RecordedSends = Arc<Mutex<Vec<(Backend, PathBuf, String, PermissionMode)>>>;

    #[derive(Clone)]
    struct PermissionRecordingFactory {
        connects: RecordedConnects,
        sends: RecordedSends,
    }

    impl PermissionRecordingFactory {
        fn new() -> Self {
            Self {
                connects: Arc::new(Mutex::new(Vec::new())),
                sends: Arc::new(Mutex::new(Vec::new())),
            }
        }
    }

    struct PermissionRecordingProvider {
        backend: Backend,
        root: PathBuf,
        queue: VecDeque<AgentEvent>,
        sends: RecordedSends,
        wake: Arc<dyn Fn() + Send + Sync>,
    }

    impl AgentProvider for PermissionRecordingProvider {
        fn submit(&mut self, command: AgentCommand) -> Result<u64, SubmitError> {
            match command {
                AgentCommand::NewSession
                | AgentCommand::NewBotSession(..)
                | AgentCommand::Resume(_) => {
                    let prov_id = match command {
                        AgentCommand::Resume(id) => id,
                        _ => format!("p-{}-{}", self.backend.key(), self.root.display()),
                    };
                    self.queue.push_back(AgentEvent::SessionOpened(
                        1,
                        Session {
                            id: prov_id,
                            cwd: self.root.clone(),
                            title: format!("Session@{}", self.root.display()),
                            model: None,
                            effort: None,
                            updated_at: None,
                        },
                        Vec::new(),
                        None,
                    ));
                    (self.wake)();
                    Ok(1)
                }
                AgentCommand::Send {
                    session,
                    text,
                    permissions,
                    ..
                } => {
                    self.sends.lock().unwrap().push((
                        self.backend,
                        self.root.clone(),
                        text.clone(),
                        permissions,
                    ));
                    let key = TurnKey {
                        session,
                        turn: "t-1".to_owned(),
                    };
                    self.queue
                        .push_back(AgentEvent::TurnStarted(Some(2), key.clone()));
                    self.queue.push_back(AgentEvent::Approval(Approval {
                        id: 1,
                        turn: key,
                        item: "i-1".to_owned(),
                        kind: ApprovalKind::Command,
                        details: "business approval".to_owned(),
                        command: Some(CommandApproval {
                            command: Some(format!("echo {text}")),
                            ..Default::default()
                        }),
                        reviewable: true,
                        decisions: vec![ApprovalDecision::Accept, ApprovalDecision::Decline],
                    }));
                    (self.wake)();
                    Ok(2)
                }
                AgentCommand::Approve { approval, .. } => {
                    let key = TurnKey {
                        session: format!("p-{}-{}", self.backend.key(), self.root.display()),
                        turn: "t-1".to_owned(),
                    };
                    self.queue.push_back(AgentEvent::ApprovalResolved(approval));
                    self.queue
                        .push_back(AgentEvent::TurnEnded(key, TurnStatus::Completed));
                    (self.wake)();
                    Ok(3)
                }
                _ => Ok(99),
            }
        }

        fn drain(&mut self) -> Vec<AgentEvent> {
            self.queue.drain(..).collect()
        }
    }

    impl ProviderFactory for PermissionRecordingFactory {
        fn connect(
            &self,
            backend: Backend,
            root: PathBuf,
            wake: Arc<dyn Fn() + Send + Sync>,
        ) -> std::io::Result<Box<dyn AgentProvider>> {
            self.connect_with_permissions(backend, root, false, wake)
        }

        fn connect_with_permissions(
            &self,
            backend: Backend,
            root: PathBuf,
            skip_permissions: bool,
            wake: Arc<dyn Fn() + Send + Sync>,
        ) -> std::io::Result<Box<dyn AgentProvider>> {
            self.connects
                .lock()
                .unwrap()
                .push((backend, root.clone(), skip_permissions));
            let mut queue = VecDeque::new();
            queue.push_back(AgentEvent::Ready {
                login_required: false,
            });
            Ok(Box::new(PermissionRecordingProvider {
                backend,
                root,
                queue,
                sends: Arc::clone(&self.sends),
                wake,
            }))
        }
    }

    #[test]
    fn resolve_dispatch_permissions_maps_defaults_explicit_limits_and_isolation() {
        for backend in [Backend::Codex, Backend::Claude, Backend::OpenCode] {
            let def = resolve_dispatch_permissions(backend, None).expect("default perms");
            assert_eq!(def.key, "full");
            assert_eq!(def.mode, PermissionMode::FullAccess);
            assert!(!def.skip_permissions);

            let skip = resolve_dispatch_permissions(backend, Some("skip")).expect("skip isolated");
            assert_eq!(skip.key, "skip");
            assert_eq!(skip.mode, PermissionMode::FullAccess);
            assert!(!skip.skip_permissions);
        }

        let agy_def =
            resolve_dispatch_permissions(Backend::Antigravity, None).expect("agy default");
        assert_eq!(agy_def.key, "skip");
        assert_eq!(agy_def.mode, PermissionMode::FullAccess);
        assert!(agy_def.skip_permissions);

        let agy_full =
            resolve_dispatch_permissions(Backend::Antigravity, Some("full")).expect("agy full");
        assert_eq!(agy_full.key, "full");
        assert_eq!(agy_full.mode, PermissionMode::FullAccess);
        assert!(!agy_full.skip_permissions);

        let agy_skip =
            resolve_dispatch_permissions(Backend::Antigravity, Some("SKIP")).expect("agy skip");
        assert_eq!(agy_skip.key, "skip");
        assert_eq!(agy_skip.mode, PermissionMode::FullAccess);
        assert!(agy_skip.skip_permissions);

        for backend in Backend::ALL {
            let ask = resolve_dispatch_permissions(backend, Some(" Ask ")).expect("ask preserved");
            assert_eq!(ask.key, "ask");
            assert_eq!(ask.mode, PermissionMode::Ask);
            assert!(!ask.skip_permissions);

            let auto = resolve_dispatch_permissions(backend, Some("auto")).expect("auto preserved");
            assert_eq!(auto.key, "auto");
            assert_eq!(auto.mode, PermissionMode::AutoReview);
            assert!(!auto.skip_permissions);
        }

        for invalid in ["", "   ", "yolo", "fullAccess"] {
            let err = resolve_dispatch_permissions(Backend::Codex, Some(invalid))
                .expect_err("invalid permissions must fail");
            assert!(
                err.contains("invalid dispatch permissions"),
                "unexpected error: {err}"
            );
        }
    }

    /// Seeds persisted project default backends via JSON so tests stay compatible with both
    /// baseline state decoding (which ignores unknown `"backend"`) and target workspaces that
    /// enforce `ProjectRecord.backend` defaults without referencing target-only fields/commands.
    fn seed_project_defaults(
        state_path: &std::path::Path,
        defaults: &[(&std::path::Path, &str, Backend)],
    ) {
        use winc_config::Json;
        let projects = defaults
            .iter()
            .map(|(root, name, backend)| {
                Json::object(vec![
                    ("root", Json::String(root.to_string_lossy().into_owned())),
                    ("name", Json::String((*name).to_owned())),
                    ("lastOpenedAt", Json::Number(1.0)),
                    ("backend", Json::String(backend.key().to_owned())),
                ])
            })
            .collect();
        let json = Json::object(vec![
            (
                "version",
                Json::Number(f64::from(crate::store::STATE_SCHEMA_VERSION)),
            ),
            ("projects", Json::Array(projects)),
        ]);
        std::fs::write(state_path, json.write(2)).expect("seed project defaults");
    }

    /// Builds a `DispatchRequest` that compiles whether `backend` is `Backend` (baseline)
    /// or `Option<Backend>` (target workspace enforcing configured default client).
    #[allow(clippy::useless_conversion)]
    fn dispatch_request(
        repo: &std::path::Path,
        branch: &str,
        backend: Backend,
        worktree_path: &std::path::Path,
        brief: &str,
        permissions: Option<&str>,
    ) -> DispatchRequest {
        DispatchRequest {
            repo: repo.to_path_buf(),
            branch: branch.to_owned(),
            base_ref: None,
            backend: backend.into(),
            brief: brief.to_owned(),
            from_bot: Some("bot-1".to_owned()),
            worktree_path: Some(worktree_path.to_path_buf()),
            model: None,
            effort: None,
            permissions: permissions.map(str::to_owned),
            fallback_backends: Vec::new(),
        }
    }

    #[test]
    fn dispatch_default_and_explicit_permissions_flow_through_connect_send_and_record() {
        let dir = temp_dispatch_dir("perm-flow");
        let repo_codex = dir.join("repo-codex");
        let repo_agy = dir.join("repo-agy");
        let wt_codex = dir.join("wt-codex");
        let wt_agy = dir.join("wt-agy");
        let wt_agy_ask = dir.join("wt-agy-ask");
        let wt_agy_full = dir.join("wt-agy-full");
        let wt_codex_skip = dir.join("wt-codex-skip");
        for path in [
            &repo_codex,
            &repo_agy,
            &wt_codex,
            &wt_agy,
            &wt_agy_ask,
            &wt_agy_full,
            &wt_codex_skip,
        ] {
            std::fs::create_dir_all(path).unwrap();
        }
        let missing_wt = dir.join("wt-invalid");
        let state_path = dir.join("ade-state.json");
        seed_project_defaults(
            &state_path,
            &[
                (&repo_codex, "repo-codex", Backend::Codex),
                (&repo_agy, "repo-agy", Backend::Antigravity),
            ],
        );

        let factory = PermissionRecordingFactory::new();
        let mut rt = InProcessTransport::start(
            RuntimeConfig {
                state_path: Some(state_path),
                host_managed_dispatch: false,
            },
            Arc::new(factory.clone()),
            || {},
        );
        assert_eq!(rt.snapshot().projects.len(), 2);

        let send_dispatch = |rt: &mut InProcessTransport,
                             repo: &PathBuf,
                             branch: &str,
                             backend: Backend,
                             wt: &PathBuf,
                             brief: &str,
                             permissions: Option<&str>| {
            rt.send(RuntimeCommand::DispatchTask(dispatch_request(
                repo,
                branch,
                backend,
                wt,
                brief,
                permissions,
            )))
            .unwrap();
        };

        send_dispatch(
            &mut rt,
            &repo_codex,
            "feat/codex-def",
            Backend::Codex,
            &wt_codex,
            "codex-def",
            None,
        );
        send_dispatch(
            &mut rt,
            &repo_agy,
            "feat/agy-def",
            Backend::Antigravity,
            &wt_agy,
            "agy-def",
            None,
        );
        send_dispatch(
            &mut rt,
            &repo_agy,
            "feat/agy-ask",
            Backend::Antigravity,
            &wt_agy_ask,
            "agy-ask",
            Some("ask"),
        );
        send_dispatch(
            &mut rt,
            &repo_agy,
            "feat/agy-full",
            Backend::Antigravity,
            &wt_agy_full,
            "agy-full",
            Some("full"),
        );
        send_dispatch(
            &mut rt,
            &repo_codex,
            "feat/codex-skip",
            Backend::Codex,
            &wt_codex_skip,
            "codex-skip",
            Some("skip"),
        );

        wait_until(|| {
            let snap = rt.snapshot();
            snap.dispatches.len() == 5
                && factory.sends.lock().unwrap().len() == 5
                && snap
                    .sessions
                    .iter()
                    .all(|s| !s.pending_approvals.is_empty())
        });

        let connects = factory.connects.lock().unwrap().clone();
        assert!(connects.contains(&(Backend::Codex, wt_codex.clone(), false)));
        assert!(connects.contains(&(Backend::Antigravity, wt_agy.clone(), true)));
        assert!(connects.contains(&(Backend::Antigravity, wt_agy_ask.clone(), false)));
        assert!(connects.contains(&(Backend::Antigravity, wt_agy_full.clone(), false)));
        assert!(connects.contains(&(Backend::Codex, wt_codex_skip.clone(), false)));

        let sends = factory.sends.lock().unwrap().clone();
        assert!(sends.contains(&(
            Backend::Codex,
            wt_codex.clone(),
            "codex-def".to_owned(),
            PermissionMode::FullAccess
        )));
        assert!(sends.contains(&(
            Backend::Antigravity,
            wt_agy.clone(),
            "agy-def".to_owned(),
            PermissionMode::FullAccess
        )));
        assert!(sends.contains(&(
            Backend::Antigravity,
            wt_agy_ask.clone(),
            "agy-ask".to_owned(),
            PermissionMode::Ask
        )));
        assert!(sends.contains(&(
            Backend::Antigravity,
            wt_agy_full.clone(),
            "agy-full".to_owned(),
            PermissionMode::FullAccess
        )));
        assert!(sends.contains(&(
            Backend::Codex,
            wt_codex_skip.clone(),
            "codex-skip".to_owned(),
            PermissionMode::FullAccess
        )));

        let snap = rt.snapshot();
        let perm_for = |branch: &str| {
            snap.dispatches
                .iter()
                .find(|d| d.branch == branch)
                .and_then(|d| d.permissions.as_deref())
        };
        assert_eq!(perm_for("feat/codex-def"), Some("full"));
        assert_eq!(perm_for("feat/agy-def"), Some("skip"));
        assert_eq!(perm_for("feat/agy-ask"), Some("ask"));
        assert_eq!(perm_for("feat/agy-full"), Some("full"));
        assert_eq!(perm_for("feat/codex-skip"), Some("skip"));

        // Business approval events remain intact and resolvable.
        let codex_approval = snap
            .sessions
            .iter()
            .find(|s| s.worktree_path == wt_codex)
            .unwrap()
            .pending_approvals[0];
        rt.send(RuntimeCommand::RespondApproval {
            approval_id: codex_approval,
            decision: ApprovalDecision::Accept,
        })
        .unwrap();
        wait_until(|| {
            rt.snapshot()
                .dispatches
                .iter()
                .any(|d| d.branch == "feat/codex-def" && d.status == DispatchStatus::Completed)
        });

        // Invalid explicit permission is rejected before creating a worktree or dispatch record.
        let _ = rt.drain_events();
        send_dispatch(
            &mut rt,
            &repo_agy,
            "feat/invalid",
            Backend::Antigravity,
            &missing_wt,
            "should-fail",
            Some("yolo"),
        );
        let mut saw_invalid = false;
        wait_until(|| {
            for ev in rt.drain_events() {
                if let RuntimeEvent::Error(RuntimeError::Provider(msg)) = ev
                    && msg.contains("invalid dispatch permissions")
                {
                    saw_invalid = true;
                    return true;
                }
            }
            false
        });
        assert!(saw_invalid);
        assert!(!missing_wt.exists());
        assert_eq!(rt.snapshot().dispatches.len(), 5);

        rt.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dispatch_default_resume_and_retry_preserve_permission_semantics() {
        let dir = temp_dispatch_dir("perm-resume");
        let repo_agy = dir.join("repo-agy");
        let repo_codex = dir.join("repo-codex");
        let wt_def = dir.join("wt-def");
        let wt_legacy = dir.join("wt-legacy");
        let wt_ask = dir.join("wt-ask");
        let wt_codex_skip = dir.join("wt-codex-skip");
        for path in [
            &repo_agy,
            &repo_codex,
            &wt_def,
            &wt_legacy,
            &wt_ask,
            &wt_codex_skip,
        ] {
            std::fs::create_dir_all(path).unwrap();
        }
        let state_path = dir.join("ade-state.json");
        seed_project_defaults(
            &state_path,
            &[
                (&repo_agy, "repo-agy", Backend::Antigravity),
                (&repo_codex, "repo-codex", Backend::Codex),
            ],
        );

        // 1) Explicit project defaults without fallback: verify default dispatch, explicit Ask, and Codex skip isolation.
        let factory1 = PermissionRecordingFactory::new();
        let mut rt1 = InProcessTransport::start(
            RuntimeConfig {
                state_path: Some(state_path.clone()),
                host_managed_dispatch: false,
            },
            Arc::new(factory1.clone()),
            || {},
        );
        assert_eq!(rt1.snapshot().projects.len(), 2);
        let now = now_secs();
        rt1.send(RuntimeCommand::DispatchTask(dispatch_request(
            &repo_agy,
            "feat/default-agy",
            Backend::Antigravity,
            &wt_def,
            "default-agy-job",
            None,
        )))
        .unwrap();
        rt1.send(RuntimeCommand::DispatchTask(dispatch_request(
            &repo_agy,
            "feat/ask-agy",
            Backend::Antigravity,
            &wt_ask,
            "ask-job",
            Some("ask"),
        )))
        .unwrap();
        rt1.send(RuntimeCommand::DispatchTask(dispatch_request(
            &repo_codex,
            "feat/skip-codex",
            Backend::Codex,
            &wt_codex_skip,
            "codex-skip-job",
            Some("skip"),
        )))
        .unwrap();

        wait_until(|| {
            rt1.snapshot().dispatches.len() == 3 && factory1.sends.lock().unwrap().len() == 3
        });
        let connects1 = factory1.connects.lock().unwrap().clone();
        assert!(connects1.contains(&(Backend::Antigravity, wt_def.clone(), true)));
        assert!(connects1.contains(&(Backend::Antigravity, wt_ask.clone(), false)));
        assert!(connects1.contains(&(Backend::Codex, wt_codex_skip.clone(), false)));

        let sends1 = factory1.sends.lock().unwrap().clone();
        assert!(sends1.contains(&(
            Backend::Antigravity,
            wt_def.clone(),
            "default-agy-job".to_owned(),
            PermissionMode::FullAccess
        )));
        assert!(sends1.contains(&(
            Backend::Antigravity,
            wt_ask.clone(),
            "ask-job".to_owned(),
            PermissionMode::Ask
        )));
        assert!(sends1.contains(&(
            Backend::Codex,
            wt_codex_skip.clone(),
            "codex-skip-job".to_owned(),
            PermissionMode::FullAccess
        )));

        let snap1 = rt1.snapshot();
        let def_rec = snap1
            .dispatches
            .iter()
            .find(|d| d.branch == "feat/default-agy")
            .unwrap()
            .clone();
        assert_eq!(def_rec.backend, Backend::Antigravity);
        assert_eq!(def_rec.permissions.as_deref(), Some("skip"));
        let ask_rec = snap1
            .dispatches
            .iter()
            .find(|d| d.branch == "feat/ask-agy")
            .unwrap()
            .clone();
        assert_eq!(ask_rec.backend, Backend::Antigravity);
        assert_eq!(ask_rec.permissions.as_deref(), Some("ask"));
        let codex_skip_rec = snap1
            .dispatches
            .iter()
            .find(|d| d.branch == "feat/skip-codex")
            .unwrap()
            .clone();
        assert_eq!(codex_skip_rec.backend, Backend::Codex);
        assert_eq!(codex_skip_rec.permissions.as_deref(), Some("skip"));
        rt1.shutdown();

        // Inject a legacy persisted Antigravity dispatch record with permissions: None.
        let mut persisted = crate::store::load_state(&state_path).expect("load state");
        persisted.dispatches.push(DispatchRecord {
            id: "dispatch-legacy".to_owned(),
            repo: repo_agy.clone(),
            branch: "feat/legacy-agy".to_owned(),
            base_ref: None,
            worktree: wt_legacy.clone(),
            backend: Backend::Antigravity,
            brief: "legacy-job".to_owned(),
            from_bot: Some("bot-1".to_owned()),
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: Vec::new(),
            session_id: "session-legacy".to_owned(),
            status: DispatchStatus::Failed,
            summary: None,
            error_code: None,
            retry_at: None,
            requested_backend: None,
            fallback_reason: None,
            created_at: now,
            updated_at: now,
        });
        persisted.sessions.push(SessionRecord {
            id: "session-legacy".to_owned(),
            backend: Backend::Antigravity,
            provider_session_id: Some("p-legacy".to_owned()),
            project_root: repo_agy.clone(),
            worktree_path: wt_legacy.clone(),
            title: "legacy".to_owned(),
            status: SessionStatus::Idle,
            active_turn: None,
            last_turn_status: None,
            last_error: None,
            pending_approvals: Vec::new(),
            pending_elicitations: Vec::new(),
            updated_at: now,
        });
        crate::store::save_state(&state_path, &persisted).expect("save legacy state");

        // 2) Restart: verify resume, idle SendPrompt, and retry permission behavior.
        let factory2 = PermissionRecordingFactory::new();
        let mut rt2 = InProcessTransport::start(
            RuntimeConfig {
                state_path: Some(state_path.clone()),
                host_managed_dispatch: false,
            },
            Arc::new(factory2.clone()),
            || {},
        );

        // Resume default Antigravity dispatch -> skip_permissions = true.
        rt2.send(RuntimeCommand::ResumeSession {
            session_id: def_rec.session_id.clone(),
        })
        .unwrap();
        // Resume explicit "ask" Antigravity dispatch -> skip_permissions = false.
        rt2.send(RuntimeCommand::ResumeSession {
            session_id: ask_rec.session_id.clone(),
        })
        .unwrap();
        // Resume Codex dispatch stored with "skip" -> skip_permissions remains false.
        rt2.send(RuntimeCommand::ResumeSession {
            session_id: codex_skip_rec.session_id.clone(),
        })
        .unwrap();
        // Idle legacy Antigravity dispatch receiving explicit Ask SendPrompt -> NO escalation.
        rt2.send(RuntimeCommand::SendPrompt {
            session_id: "session-legacy".to_owned(),
            text: "follow-up-ask".to_owned(),
            model: None,
            effort: None,
            permissions: PermissionMode::Ask,
            plan_mode: false,
        })
        .unwrap();
        // Retry legacy dispatch without override -> resolves to Antigravity default ("skip", FullAccess, skip=true).
        rt2.send(RuntimeCommand::DispatchTask(dispatch_request(
            &repo_agy,
            "feat/legacy-agy",
            Backend::Antigravity,
            &wt_legacy,
            "legacy-retry",
            None,
        )))
        .unwrap();

        wait_until(|| {
            factory2.connects.lock().unwrap().len() == 5
                && factory2.sends.lock().unwrap().len() == 2
                && rt2
                    .snapshot()
                    .dispatches
                    .iter()
                    .any(|d| d.id != "dispatch-legacy" && d.branch == "feat/legacy-agy")
        });

        let connects2 = factory2.connects.lock().unwrap().clone();
        assert!(connects2.contains(&(Backend::Antigravity, wt_def.clone(), true)));
        assert!(connects2.contains(&(Backend::Antigravity, wt_ask.clone(), false)));
        assert!(connects2.contains(&(Backend::Codex, wt_codex_skip.clone(), false)));
        // Count connects to wt_legacy: one with false (Ask follow-up), one with true (default retry).
        let legacy_connects: Vec<bool> = connects2
            .iter()
            .filter(|(b, p, _)| *b == Backend::Antigravity && p == &wt_legacy)
            .map(|(_, _, skip)| *skip)
            .collect();
        assert_eq!(legacy_connects.len(), 2);
        assert!(legacy_connects.contains(&false));
        assert!(legacy_connects.contains(&true));

        let sends2 = factory2.sends.lock().unwrap().clone();
        assert!(sends2.contains(&(
            Backend::Antigravity,
            wt_legacy.clone(),
            "follow-up-ask".to_owned(),
            PermissionMode::Ask
        )));
        assert!(sends2.contains(&(
            Backend::Antigravity,
            wt_legacy.clone(),
            "legacy-retry".to_owned(),
            PermissionMode::FullAccess
        )));

        let retry_rec = rt2
            .snapshot()
            .dispatches
            .iter()
            .find(|d| d.id != "dispatch-legacy" && d.branch == "feat/legacy-agy")
            .unwrap()
            .clone();
        assert_eq!(retry_rec.backend, Backend::Antigravity);
        assert_eq!(retry_rec.permissions.as_deref(), Some("skip"));

        rt2.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_dispatch_without_permissions_resume_does_not_escalate() {
        let dir = temp_dispatch_dir("perm-legacy-resume");
        let repo_agy = dir.join("repo-agy");
        let wt_legacy_resume = dir.join("wt-legacy-resume");
        let wt_legacy_full = dir.join("wt-legacy-full");
        let wt_skip_resume = dir.join("wt-skip-resume");
        for path in [
            &repo_agy,
            &wt_legacy_resume,
            &wt_legacy_full,
            &wt_skip_resume,
        ] {
            std::fs::create_dir_all(path).unwrap();
        }
        let state_path = dir.join("ade-state.json");
        seed_project_defaults(
            &state_path,
            &[(&repo_agy, "repo-agy", Backend::Antigravity)],
        );

        let now = now_secs();
        let mut persisted = crate::store::load_state(&state_path).expect("load state");
        for (did, sid, pid, branch, wt, perms) in [
            (
                "dispatch-legacy-resume",
                "session-legacy-resume",
                "p-legacy-resume",
                "feat/legacy-resume",
                &wt_legacy_resume,
                None,
            ),
            (
                "dispatch-legacy-full",
                "session-legacy-full",
                "p-legacy-full",
                "feat/legacy-full",
                &wt_legacy_full,
                None,
            ),
            (
                "dispatch-skip-resume",
                "session-skip-resume",
                "p-skip-resume",
                "feat/skip-resume",
                &wt_skip_resume,
                Some("skip".to_owned()),
            ),
        ] {
            persisted.dispatches.push(DispatchRecord {
                id: did.to_owned(),
                repo: repo_agy.clone(),
                branch: branch.to_owned(),
                base_ref: None,
                worktree: wt.clone(),
                backend: Backend::Antigravity,
                brief: branch.to_owned(),
                from_bot: Some("bot-1".to_owned()),
                model: None,
                effort: None,
                permissions: perms,
                fallback_backends: Vec::new(),
                session_id: sid.to_owned(),
                status: DispatchStatus::Failed,
                summary: None,
                error_code: None,
                retry_at: None,
                requested_backend: None,
                fallback_reason: None,
                created_at: now,
                updated_at: now,
            });
            persisted.sessions.push(SessionRecord {
                id: sid.to_owned(),
                backend: Backend::Antigravity,
                provider_session_id: Some(pid.to_owned()),
                project_root: repo_agy.clone(),
                worktree_path: wt.clone(),
                title: branch.to_owned(),
                status: SessionStatus::Idle,
                active_turn: None,
                last_turn_status: None,
                last_error: None,
                pending_approvals: Vec::new(),
                pending_elicitations: Vec::new(),
                updated_at: now,
            });
        }
        crate::store::save_state(&state_path, &persisted).expect("save state");
        let saved_json = std::fs::read_to_string(&state_path).expect("read state json");
        assert!(saved_json.contains("\"permissions\": \"skip\""));
        assert!(!saved_json.contains("\"permissions\": null"));

        let factory = PermissionRecordingFactory::new();
        let mut rt = InProcessTransport::start(
            RuntimeConfig {
                state_path: Some(state_path),
                host_managed_dispatch: false,
            },
            Arc::new(factory.clone()),
            || {},
        );

        // Plain ResumeSession on legacy None record must NOT escalate to skip_permissions.
        rt.send(RuntimeCommand::ResumeSession {
            session_id: "session-legacy-resume".to_owned(),
        })
        .unwrap();
        // Idle FullAccess SendPrompt on legacy None record must NOT escalate to skip_permissions.
        rt.send(RuntimeCommand::SendPrompt {
            session_id: "session-legacy-full".to_owned(),
            text: "legacy-full-followup".to_owned(),
            model: None,
            effort: None,
            permissions: PermissionMode::FullAccess,
            plan_mode: false,
        })
        .unwrap();
        // Persisted explicit "skip" dispatch resumes with skip_permissions = true.
        rt.send(RuntimeCommand::ResumeSession {
            session_id: "session-skip-resume".to_owned(),
        })
        .unwrap();
        // Auto-retry (new DispatchTask with omitted permissions) still uses Antigravity default ("skip").
        rt.send(RuntimeCommand::DispatchTask(dispatch_request(
            &repo_agy,
            "feat/legacy-resume",
            Backend::Antigravity,
            &wt_legacy_resume,
            "legacy-resume-retry",
            None,
        )))
        .unwrap();

        wait_until(|| {
            factory.connects.lock().unwrap().len() == 4
                && factory.sends.lock().unwrap().len() == 2
                && rt
                    .snapshot()
                    .dispatches
                    .iter()
                    .any(|d| d.id != "dispatch-legacy-resume" && d.branch == "feat/legacy-resume")
        });

        let connects = factory.connects.lock().unwrap().clone();
        let connects_for = |wt: &PathBuf| -> Vec<bool> {
            connects
                .iter()
                .filter(|(b, p, _)| *b == Backend::Antigravity && p == wt)
                .map(|(_, _, skip)| *skip)
                .collect()
        };
        assert_eq!(connects_for(&wt_legacy_resume), vec![false, true]);
        assert_eq!(connects_for(&wt_legacy_full), vec![false]);
        assert_eq!(connects_for(&wt_skip_resume), vec![true]);

        let retry_rec = rt
            .snapshot()
            .dispatches
            .iter()
            .find(|d| d.id != "dispatch-legacy-resume" && d.branch == "feat/legacy-resume")
            .unwrap()
            .clone();
        assert_eq!(retry_rec.permissions.as_deref(), Some("skip"));

        rt.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manual_session_start_resume_and_send_are_not_escalated() {
        let dir = temp_dispatch_dir("perm-manual");
        let wt = dir.join("wt-manual");
        std::fs::create_dir_all(&wt).unwrap();
        let state_path = dir.join("ade-state.json");

        let factory1 = PermissionRecordingFactory::new();
        let mut rt1 = InProcessTransport::start(
            RuntimeConfig {
                state_path: Some(state_path.clone()),
                host_managed_dispatch: false,
            },
            Arc::new(factory1.clone()),
            || {},
        );
        rt1.send(RuntimeCommand::StartSession {
            backend: Backend::Antigravity,
            project_root: dir.clone(),
            worktree_path: wt.clone(),
            title: Some("manual".to_owned()),
        })
        .unwrap();
        wait_until(|| {
            rt1.snapshot()
                .sessions
                .iter()
                .any(|s| s.provider_session_id.is_some())
        });
        let sid = rt1.snapshot().sessions[0].id.clone();
        rt1.send(RuntimeCommand::SendPrompt {
            session_id: sid.clone(),
            text: "manual-ask".to_owned(),
            model: None,
            effort: None,
            permissions: PermissionMode::Ask,
            plan_mode: false,
        })
        .unwrap();
        wait_until(|| factory1.sends.lock().unwrap().len() == 1);
        assert_eq!(
            *factory1.connects.lock().unwrap(),
            vec![(Backend::Antigravity, wt.clone(), false)]
        );
        assert_eq!(
            *factory1.sends.lock().unwrap(),
            vec![(
                Backend::Antigravity,
                wt.clone(),
                "manual-ask".to_owned(),
                PermissionMode::Ask
            )]
        );
        rt1.shutdown();

        // After restart, even a FullAccess follow-up on a manual Antigravity session keeps skip_permissions = false.
        let factory2 = PermissionRecordingFactory::new();
        let mut rt2 = InProcessTransport::start(
            RuntimeConfig {
                state_path: Some(state_path),
                host_managed_dispatch: false,
            },
            Arc::new(factory2.clone()),
            || {},
        );
        rt2.send(RuntimeCommand::SendPrompt {
            session_id: sid,
            text: "manual-followup".to_owned(),
            model: None,
            effort: None,
            permissions: PermissionMode::FullAccess,
            plan_mode: false,
        })
        .unwrap();
        wait_until(|| factory2.sends.lock().unwrap().len() == 1);
        assert_eq!(
            *factory2.connects.lock().unwrap(),
            vec![(Backend::Antigravity, wt.clone(), false)]
        );
        assert_eq!(
            *factory2.sends.lock().unwrap(),
            vec![(
                Backend::Antigravity,
                wt,
                "manual-followup".to_owned(),
                PermissionMode::FullAccess
            )]
        );

        rt2.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    type SwitchConnectLog = Arc<Mutex<Vec<(usize, Backend, PathBuf, bool)>>>;
    type SwitchResumeLog = Arc<Mutex<Vec<(usize, bool, String)>>>;
    type SwitchSendLog = Arc<Mutex<Vec<(usize, bool, String, PermissionMode)>>>;

    #[derive(Clone)]
    struct SwitchPermissionFactory {
        next_conn_id: Arc<std::sync::atomic::AtomicUsize>,
        connects: SwitchConnectLog,
        resumes: SwitchResumeLog,
        sends: SwitchSendLog,
        fail_restricted_connect: Arc<std::sync::atomic::AtomicBool>,
        emit_ready: Arc<std::sync::atomic::AtomicBool>,
    }

    impl SwitchPermissionFactory {
        fn new() -> Self {
            Self {
                next_conn_id: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                connects: Arc::new(Mutex::new(Vec::new())),
                resumes: Arc::new(Mutex::new(Vec::new())),
                sends: Arc::new(Mutex::new(Vec::new())),
                fail_restricted_connect: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                emit_ready: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            }
        }
    }

    struct SwitchPermissionProvider {
        conn_id: usize,
        skip_permissions: bool,
        backend: Backend,
        root: PathBuf,
        queue: VecDeque<AgentEvent>,
        last_turn: Option<TurnKey>,
        resumes: SwitchResumeLog,
        sends: SwitchSendLog,
        wake: Arc<dyn Fn() + Send + Sync>,
    }

    impl AgentProvider for SwitchPermissionProvider {
        fn submit(&mut self, command: AgentCommand) -> Result<u64, SubmitError> {
            match command {
                AgentCommand::NewSession
                | AgentCommand::NewBotSession(..)
                | AgentCommand::Resume(_) => {
                    let prov_id = match command {
                        AgentCommand::Resume(id) => {
                            self.resumes.lock().unwrap().push((
                                self.conn_id,
                                self.skip_permissions,
                                id.clone(),
                            ));
                            id
                        }
                        _ => format!("p-{}-{}", self.backend.key(), self.root.display()),
                    };
                    self.queue.push_back(AgentEvent::SessionOpened(
                        1,
                        Session {
                            id: prov_id,
                            cwd: self.root.clone(),
                            title: format!("Session@{}", self.root.display()),
                            model: None,
                            effort: None,
                            updated_at: None,
                        },
                        Vec::new(),
                        None,
                    ));
                    (self.wake)();
                    Ok(1)
                }
                AgentCommand::Send {
                    session,
                    text,
                    permissions,
                    ..
                } => {
                    self.sends.lock().unwrap().push((
                        self.conn_id,
                        self.skip_permissions,
                        text.clone(),
                        permissions,
                    ));
                    let key = TurnKey {
                        session,
                        turn: format!("t-{}-{}", self.conn_id, text),
                    };
                    self.last_turn = Some(key.clone());
                    self.queue
                        .push_back(AgentEvent::TurnStarted(Some(2), key.clone()));
                    self.queue.push_back(AgentEvent::Approval(Approval {
                        id: 1,
                        turn: key,
                        item: "i-1".to_owned(),
                        kind: ApprovalKind::Command,
                        details: "switch approval".to_owned(),
                        command: Some(CommandApproval {
                            command: Some(format!("echo {text}")),
                            ..Default::default()
                        }),
                        reviewable: true,
                        decisions: vec![ApprovalDecision::Accept, ApprovalDecision::Decline],
                    }));
                    (self.wake)();
                    Ok(2)
                }
                AgentCommand::Approve { approval, .. } => {
                    let key = self.last_turn.take().unwrap_or_else(|| TurnKey {
                        session: format!("p-{}-{}", self.backend.key(), self.root.display()),
                        turn: format!("t-{}", self.conn_id),
                    });
                    self.queue.push_back(AgentEvent::ApprovalResolved(approval));
                    self.queue
                        .push_back(AgentEvent::TurnEnded(key, TurnStatus::Completed));
                    (self.wake)();
                    Ok(3)
                }
                _ => Ok(99),
            }
        }

        fn drain(&mut self) -> Vec<AgentEvent> {
            self.queue.drain(..).collect()
        }
    }

    impl ProviderFactory for SwitchPermissionFactory {
        fn connect(
            &self,
            backend: Backend,
            root: PathBuf,
            wake: Arc<dyn Fn() + Send + Sync>,
        ) -> std::io::Result<Box<dyn AgentProvider>> {
            self.connect_with_permissions(backend, root, false, wake)
        }

        fn connect_with_permissions(
            &self,
            backend: Backend,
            root: PathBuf,
            skip_permissions: bool,
            wake: Arc<dyn Fn() + Send + Sync>,
        ) -> std::io::Result<Box<dyn AgentProvider>> {
            if !skip_permissions
                && self
                    .fail_restricted_connect
                    .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err(std::io::Error::other("simulated restricted spawn failure"));
            }
            let conn_id = self
                .next_conn_id
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.connects
                .lock()
                .unwrap()
                .push((conn_id, backend, root.clone(), skip_permissions));
            let mut queue = VecDeque::new();
            if self.emit_ready.load(std::sync::atomic::Ordering::SeqCst) {
                queue.push_back(AgentEvent::Ready {
                    login_required: false,
                });
            }
            Ok(Box::new(SwitchPermissionProvider {
                conn_id,
                skip_permissions,
                backend,
                root,
                queue,
                last_turn: None,
                resumes: Arc::clone(&self.resumes),
                sends: Arc::clone(&self.sends),
                wake,
            }))
        }
    }

    fn drain_provider_errors(rt: &mut InProcessTransport) -> Vec<String> {
        rt.drain_events()
            .into_iter()
            .filter_map(|ev| match ev {
                RuntimeEvent::Error(RuntimeError::Provider(msg)) => Some(msg),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn skip_connection_switches_to_restricted_permission_on_idle_followup_and_preserves_context() {
        let dir = temp_dispatch_dir("perm-switch-idle");
        let repo_agy = dir.join("repo-agy");
        let wt_ask = dir.join("wt-ask");
        let wt_auto = dir.join("wt-auto");
        for path in [&repo_agy, &wt_ask, &wt_auto] {
            std::fs::create_dir_all(path).unwrap();
        }
        let state_path = dir.join("ade-state.json");
        seed_project_defaults(
            &state_path,
            &[(&repo_agy, "repo-agy", Backend::Antigravity)],
        );

        let factory = SwitchPermissionFactory::new();
        let mut rt = InProcessTransport::start(
            RuntimeConfig {
                state_path: Some(state_path),
                host_managed_dispatch: false,
            },
            Arc::new(factory.clone()),
            || {},
        );

        // Case 1: idle skip connection -> explicit Ask switches to skip=false, then AutoReview reuses it.
        rt.send(RuntimeCommand::DispatchTask(dispatch_request(
            &repo_agy,
            "feat/switch-ask",
            Backend::Antigravity,
            &wt_ask,
            "initial-skip",
            None,
        )))
        .unwrap();
        wait_until(|| {
            rt.snapshot()
                .sessions
                .iter()
                .any(|s| s.worktree_path == wt_ask && !s.pending_approvals.is_empty())
        });
        let s1 = rt
            .snapshot()
            .sessions
            .into_iter()
            .find(|s| s.worktree_path == wt_ask)
            .unwrap();
        let s1_id = s1.id.clone();
        let s1_prov = s1.provider_session_id.clone().unwrap();
        rt.send(RuntimeCommand::RespondApproval {
            approval_id: s1.pending_approvals[0],
            decision: ApprovalDecision::Accept,
        })
        .unwrap();
        wait_until(|| {
            rt.snapshot()
                .sessions
                .iter()
                .any(|s| s.id == s1_id && s.status == SessionStatus::Ready)
        });
        let transcript_before = rt
            .snapshot()
            .transcripts
            .get(&s1_id)
            .cloned()
            .unwrap_or_default();
        assert!(
            transcript_before.iter().any(|e| e.text == "initial-skip"),
            "expected initial transcript entry before switch"
        );

        rt.send(RuntimeCommand::SendPrompt {
            session_id: s1_id.clone(),
            text: "followup-ask".to_owned(),
            model: None,
            effort: None,
            permissions: PermissionMode::Ask,
            plan_mode: false,
        })
        .unwrap();
        wait_until(|| {
            factory.sends.lock().unwrap().len() == 2
                && rt
                    .snapshot()
                    .sessions
                    .iter()
                    .any(|s| s.id == s1_id && !s.pending_approvals.is_empty())
        });
        let transcript_after = rt
            .snapshot()
            .transcripts
            .get(&s1_id)
            .cloned()
            .unwrap_or_default();
        assert!(
            transcript_after.iter().any(|e| e.text == "initial-skip"),
            "existing transcript context must be preserved across permission switch"
        );
        assert!(
            transcript_after.iter().any(|e| e.text == "followup-ask"),
            "follow-up prompt must appear in transcript after switch"
        );

        let approval_ask = rt
            .snapshot()
            .sessions
            .into_iter()
            .find(|s| s.id == s1_id)
            .unwrap()
            .pending_approvals[0];
        rt.send(RuntimeCommand::RespondApproval {
            approval_id: approval_ask,
            decision: ApprovalDecision::Accept,
        })
        .unwrap();
        wait_until(|| {
            rt.snapshot()
                .sessions
                .iter()
                .any(|s| s.id == s1_id && s.status == SessionStatus::Ready)
        });
        rt.send(RuntimeCommand::SendPrompt {
            session_id: s1_id.clone(),
            text: "followup-auto".to_owned(),
            model: None,
            effort: None,
            permissions: PermissionMode::AutoReview,
            plan_mode: false,
        })
        .unwrap();
        wait_until(|| factory.sends.lock().unwrap().len() == 3);

        let connects1 = factory.connects.lock().unwrap().clone();
        assert_eq!(connects1.len(), 2);
        assert_eq!(connects1[0], (0, Backend::Antigravity, wt_ask.clone(), true));
        assert_eq!(
            connects1[1],
            (1, Backend::Antigravity, wt_ask.clone(), false)
        );
        let resumes1 = factory.resumes.lock().unwrap().clone();
        assert_eq!(resumes1, vec![(1, false, s1_prov)]);
        let sends1 = factory.sends.lock().unwrap().clone();
        assert_eq!(
            sends1,
            vec![
                (
                    0,
                    true,
                    "initial-skip".to_owned(),
                    PermissionMode::FullAccess
                ),
                (1, false, "followup-ask".to_owned(), PermissionMode::Ask),
                (
                    1,
                    false,
                    "followup-auto".to_owned(),
                    PermissionMode::AutoReview
                ),
            ]
        );

        // Case 2: idle skip connection -> direct AutoReview also switches to skip=false and resumes.
        rt.send(RuntimeCommand::DispatchTask(dispatch_request(
            &repo_agy,
            "feat/switch-auto",
            Backend::Antigravity,
            &wt_auto,
            "initial-skip-auto",
            None,
        )))
        .unwrap();
        wait_until(|| {
            rt.snapshot()
                .sessions
                .iter()
                .any(|s| s.worktree_path == wt_auto && !s.pending_approvals.is_empty())
        });
        let s2 = rt
            .snapshot()
            .sessions
            .into_iter()
            .find(|s| s.worktree_path == wt_auto)
            .unwrap();
        let s2_id = s2.id.clone();
        let s2_prov = s2.provider_session_id.clone().unwrap();
        rt.send(RuntimeCommand::RespondApproval {
            approval_id: s2.pending_approvals[0],
            decision: ApprovalDecision::Accept,
        })
        .unwrap();
        wait_until(|| {
            rt.snapshot()
                .sessions
                .iter()
                .any(|s| s.id == s2_id && s.status == SessionStatus::Ready)
        });
        rt.send(RuntimeCommand::SendPrompt {
            session_id: s2_id,
            text: "direct-auto".to_owned(),
            model: None,
            effort: None,
            permissions: PermissionMode::AutoReview,
            plan_mode: false,
        })
        .unwrap();
        wait_until(|| factory.sends.lock().unwrap().len() == 5);

        let connects2 = factory.connects.lock().unwrap().clone();
        assert_eq!(connects2.len(), 4);
        assert_eq!(connects2[2], (2, Backend::Antigravity, wt_auto.clone(), true));
        assert_eq!(connects2[3], (3, Backend::Antigravity, wt_auto, false));
        let resumes2 = factory.resumes.lock().unwrap().clone();
        assert!(resumes2.contains(&(3, false, s2_prov)));
        let sends2 = factory.sends.lock().unwrap().clone();
        assert!(sends2.contains(&(
            3,
            false,
            "direct-auto".to_owned(),
            PermissionMode::AutoReview
        )));
        assert!(
            !sends2
                .iter()
                .any(|(_, skip, _, mode)| *skip && *mode != PermissionMode::FullAccess),
            "restricted prompt must never be sent to a skip_permissions process"
        );

        rt.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skip_connection_rejects_restricted_permission_when_busy_or_reconnect_fails() {
        let dir = temp_dispatch_dir("perm-switch-reject");
        let repo_agy = dir.join("repo-agy");
        let wt_busy = dir.join("wt-busy");
        let wt_starting = dir.join("wt-starting");
        for path in [&repo_agy, &wt_busy, &wt_starting] {
            std::fs::create_dir_all(path).unwrap();
        }
        let state_path = dir.join("ade-state.json");
        seed_project_defaults(
            &state_path,
            &[(&repo_agy, "repo-agy", Backend::Antigravity)],
        );

        let factory = SwitchPermissionFactory::new();
        let mut rt = InProcessTransport::start(
            RuntimeConfig {
                state_path: Some(state_path),
                host_managed_dispatch: false,
            },
            Arc::new(factory.clone()),
            || {},
        );

        // 1) Busy (WaitingInput / active turn): Ask and AutoReview are refused safely.
        rt.send(RuntimeCommand::DispatchTask(dispatch_request(
            &repo_agy,
            "feat/busy",
            Backend::Antigravity,
            &wt_busy,
            "initial-busy",
            None,
        )))
        .unwrap();
        wait_until(|| {
            rt.snapshot()
                .sessions
                .iter()
                .any(|s| s.worktree_path == wt_busy && !s.pending_approvals.is_empty())
        });
        let s1 = rt
            .snapshot()
            .sessions
            .into_iter()
            .find(|s| s.worktree_path == wt_busy)
            .unwrap();
        let s1_id = s1.id.clone();
        let _ = drain_provider_errors(&mut rt);

        rt.send(RuntimeCommand::SendPrompt {
            session_id: s1_id.clone(),
            text: "busy-ask".to_owned(),
            model: None,
            effort: None,
            permissions: PermissionMode::Ask,
            plan_mode: false,
        })
        .unwrap();
        rt.send(RuntimeCommand::SendPrompt {
            session_id: s1_id.clone(),
            text: "busy-auto".to_owned(),
            model: None,
            effort: None,
            permissions: PermissionMode::AutoReview,
            plan_mode: false,
        })
        .unwrap();
        let mut errors = Vec::new();
        wait_until(|| {
            errors.extend(drain_provider_errors(&mut rt));
            errors.len() >= 2
        });
        assert!(errors.iter().all(|msg| msg.contains("busy")));
        assert_eq!(factory.connects.lock().unwrap().len(), 1);
        assert_eq!(factory.sends.lock().unwrap().len(), 1);

        // 2) Idle reconnect failure: restricted prompt is refused and never sent to skip process.
        rt.send(RuntimeCommand::RespondApproval {
            approval_id: s1.pending_approvals[0],
            decision: ApprovalDecision::Accept,
        })
        .unwrap();
        wait_until(|| {
            rt.snapshot()
                .sessions
                .iter()
                .any(|s| s.id == s1_id && s.status == SessionStatus::Ready)
        });
        factory
            .fail_restricted_connect
            .store(true, std::sync::atomic::Ordering::SeqCst);
        errors.clear();
        rt.send(RuntimeCommand::SendPrompt {
            session_id: s1_id.clone(),
            text: "fail-ask".to_owned(),
            model: None,
            effort: None,
            permissions: PermissionMode::Ask,
            plan_mode: false,
        })
        .unwrap();
        wait_until(|| {
            errors.extend(drain_provider_errors(&mut rt));
            !errors.is_empty()
        });
        assert!(
            errors.iter().any(|msg| msg.contains("failed to switch")),
            "unexpected errors: {errors:?}"
        );
        let s1_after = rt
            .snapshot()
            .sessions
            .into_iter()
            .find(|s| s.id == s1_id)
            .unwrap();
        assert_eq!(s1_after.status, SessionStatus::Ready);
        assert!(s1_after.last_error.is_some());
        assert_eq!(factory.connects.lock().unwrap().len(), 1);
        assert_eq!(factory.sends.lock().unwrap().len(), 1);

        // 3) Starting handshake before Ready/SessionOpened (with existing provider_session_id) is also busy.
        let s2_id = "s-starting-skip".to_owned();
        let state_path_starting = dir.join("ade-state-starting.json");
        let now = now_secs();
        let mut starting_state = crate::store::PersistedState {
            version: crate::store::STATE_SCHEMA_VERSION,
            ..Default::default()
        };
        starting_state.dispatches.push(DispatchRecord {
            id: "d-starting".to_owned(),
            repo: repo_agy.clone(),
            branch: "feat/starting".to_owned(),
            base_ref: None,
            worktree: wt_starting.clone(),
            backend: Backend::Antigravity,
            brief: "initial-starting".to_owned(),
            from_bot: Some("bot-1".to_owned()),
            model: None,
            effort: None,
            permissions: Some("skip".to_owned()),
            fallback_backends: Vec::new(),
            session_id: s2_id.clone(),
            status: DispatchStatus::Completed,
            summary: None,
            error_code: None,
            retry_at: None,
            requested_backend: None,
            fallback_reason: None,
            created_at: now,
            updated_at: now,
        });
        starting_state.sessions.push(SessionRecord {
            id: s2_id.clone(),
            backend: Backend::Antigravity,
            provider_session_id: Some("p-starting".to_owned()),
            project_root: repo_agy,
            worktree_path: wt_starting,
            title: "feat/starting".to_owned(),
            status: SessionStatus::Idle,
            active_turn: None,
            last_turn_status: Some(TurnStatus::Completed),
            last_error: None,
            pending_approvals: Vec::new(),
            pending_elicitations: Vec::new(),
            updated_at: now,
        });
        crate::store::save_state(&state_path_starting, &starting_state)
            .expect("save starting state");
        rt.shutdown();

        let factory_starting = SwitchPermissionFactory::new();
        factory_starting
            .emit_ready
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let mut rt_starting = InProcessTransport::start(
            RuntimeConfig {
                state_path: Some(state_path_starting),
                host_managed_dispatch: false,
            },
            Arc::new(factory_starting.clone()),
            || {},
        );
        rt_starting
            .send(RuntimeCommand::ResumeSession {
                session_id: s2_id.clone(),
            })
            .unwrap();
        wait_until(|| {
            rt_starting
                .snapshot()
                .sessions
                .iter()
                .any(|s| s.id == s2_id && s.status == SessionStatus::Starting)
        });
        let _ = drain_provider_errors(&mut rt_starting);
        errors.clear();
        rt_starting
            .send(RuntimeCommand::SendPrompt {
                session_id: s2_id,
                text: "starting-ask".to_owned(),
                model: None,
                effort: None,
                permissions: PermissionMode::Ask,
                plan_mode: false,
            })
            .unwrap();
        wait_until(|| {
            errors.extend(drain_provider_errors(&mut rt_starting));
            !errors.is_empty()
        });
        assert!(
            errors.iter().any(|msg| msg.contains("busy")),
            "expected busy rejection while Starting, got: {errors:?}"
        );
        assert_eq!(factory_starting.connects.lock().unwrap().len(), 1);
        assert!(factory_starting.sends.lock().unwrap().is_empty());

        rt_starting.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disconnected_skip_dispatch_resume_uses_restricted_permission_and_preserves_context() {
        let dir = temp_dispatch_dir("perm-disc-resume");
        let repo_agy = dir.join("repo-agy");
        let wt_fail = dir.join("wt-fail");
        let wt_ok = dir.join("wt-ok");
        for path in [&repo_agy, &wt_fail, &wt_ok] {
            std::fs::create_dir_all(path).unwrap();
        }
        let state_path = dir.join("ade-state.json");
        let now = now_secs();
        let mut persisted = crate::store::PersistedState {
            version: crate::store::STATE_SCHEMA_VERSION,
            ..Default::default()
        };
        for (id, branch, wt, sid, pid) in [
            ("d-fail", "feat/disc-fail", &wt_fail, "s-disc-fail", "p-disc-fail"),
            ("d-ok", "feat/disc-ok", &wt_ok, "s-disc-ok", "p-disc-ok"),
        ] {
            persisted.dispatches.push(DispatchRecord {
                id: id.to_owned(),
                repo: repo_agy.clone(),
                branch: branch.to_owned(),
                base_ref: None,
                worktree: wt.clone(),
                backend: Backend::Antigravity,
                brief: "initial".to_owned(),
                from_bot: Some("bot-1".to_owned()),
                model: None,
                effort: None,
                permissions: Some("skip".to_owned()),
                fallback_backends: Vec::new(),
                session_id: sid.to_owned(),
                status: DispatchStatus::Completed,
                summary: None,
                error_code: None,
                retry_at: None,
                requested_backend: None,
                fallback_reason: None,
                created_at: now,
                updated_at: now,
            });
            persisted.sessions.push(SessionRecord {
                id: sid.to_owned(),
                backend: Backend::Antigravity,
                provider_session_id: Some(pid.to_owned()),
                project_root: repo_agy.clone(),
                worktree_path: wt.clone(),
                title: branch.to_owned(),
                status: SessionStatus::Idle,
                active_turn: None,
                last_turn_status: Some(TurnStatus::Completed),
                last_error: None,
                pending_approvals: Vec::new(),
                pending_elicitations: Vec::new(),
                updated_at: now,
            });
        }
        crate::store::save_state(&state_path, &persisted).expect("save state");

        let factory = SwitchPermissionFactory::new();
        factory
            .fail_restricted_connect
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let mut rt = InProcessTransport::start(
            RuntimeConfig {
                state_path: Some(state_path),
                host_managed_dispatch: false,
            },
            Arc::new(factory.clone()),
            || {},
        );

        // 1) Restricted connect failure on disconnected Idle skip dispatch rejects safely.
        rt.send(RuntimeCommand::SendPrompt {
            session_id: "s-disc-fail".to_owned(),
            text: "disc-fail-ask".to_owned(),
            model: None,
            effort: None,
            permissions: PermissionMode::Ask,
            plan_mode: false,
        })
        .unwrap();
        let mut errors = Vec::new();
        wait_until(|| {
            errors.extend(drain_provider_errors(&mut rt));
            !errors.is_empty()
                && rt
                    .snapshot()
                    .sessions
                    .iter()
                    .any(|s| s.id == "s-disc-fail" && s.status == SessionStatus::Disconnected)
        });
        assert!(factory.connects.lock().unwrap().is_empty());
        assert!(factory.sends.lock().unwrap().is_empty());

        // 2) Successful restricted resume preserves provider session id via Resume and uses skip=false.
        factory
            .fail_restricted_connect
            .store(false, std::sync::atomic::Ordering::SeqCst);
        rt.send(RuntimeCommand::SendPrompt {
            session_id: "s-disc-ok".to_owned(),
            text: "disc-auto".to_owned(),
            model: None,
            effort: None,
            permissions: PermissionMode::AutoReview,
            plan_mode: false,
        })
        .unwrap();
        wait_until(|| factory.sends.lock().unwrap().len() == 1);
        assert_eq!(
            *factory.connects.lock().unwrap(),
            vec![(0, Backend::Antigravity, wt_ok, false)]
        );
        assert_eq!(
            *factory.resumes.lock().unwrap(),
            vec![(0, false, "p-disc-ok".to_owned())]
        );
        assert_eq!(
            *factory.sends.lock().unwrap(),
            vec![(
                0,
                false,
                "disc-auto".to_owned(),
                PermissionMode::AutoReview
            )]
        );

        rt.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct ProxyResetGuard(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

    impl ProxyResetGuard {
        fn acquire() -> Self {
            static LOCK: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();
            let guard = LOCK
                .get_or_init(|| Mutex::new(()))
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            Self(guard)
        }
    }

    impl Drop for ProxyResetGuard {
        fn drop(&mut self) {
            winc_editor::proxy::configure(&winc_config::Config::default());
        }
    }

    #[cfg(unix)]
    fn write_env_probe_script(path: &std::path::Path, out_file: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;

        let script = format!(
            "#!/bin/sh\n\
out='{}'\n\
{{\n\
  printf 'ARGS=%s\\n' \"$*\"\n\
  printf 'PATH=%s\\n' \"$PATH\"\n\
  printf 'http_proxy=%s\\n' \"${{http_proxy-__UNSET__}}\"\n\
  printf 'https_proxy=%s\\n' \"${{https_proxy-__UNSET__}}\"\n\
  printf 'all_proxy=%s\\n' \"${{all_proxy-__UNSET__}}\"\n\
  printf 'no_proxy=%s\\n' \"${{no_proxy-__UNSET__}}\"\n\
  printf 'HTTP_PROXY=%s\\n' \"${{HTTP_PROXY-__UNSET__}}\"\n\
  printf 'HTTPS_PROXY=%s\\n' \"${{HTTPS_PROXY-__UNSET__}}\"\n\
  printf 'ALL_PROXY=%s\\n' \"${{ALL_PROXY-__UNSET__}}\"\n\
  printf 'NO_PROXY=%s\\n' \"${{NO_PROXY-__UNSET__}}\"\n\
  printf 'DONE=1\\n'\n\
}} > \"$out\"\n\
while IFS= read -r _; do :; done\n",
            out_file.display().to_string().replace('\'', "'\\''")
        );
        std::fs::write(path, script).expect("write probe script");
        let mut perms = std::fs::metadata(path).expect("stat probe script").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).expect("chmod probe script");
    }

    #[cfg(unix)]
    fn wait_for_probe_output(out_file: &PathBuf) -> std::collections::BTreeMap<String, String> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(content) = std::fs::read_to_string(out_file)
                && content.contains("DONE=1")
            {
                return content
                    .lines()
                    .filter_map(|line| line.split_once('='))
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .collect();
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("timed out waiting for probe output at {}", out_file.display());
    }

    #[test]
    fn default_provider_factory_follows_dynamic_agent_proxy_policy_and_headless_defaults() {
        let _reset = ProxyResetGuard::acquire();
        let shell = winc_editor::shell::Shell::with_vars(vec![
            ("PATH".into(), "/custom/login/bin:/usr/bin:/bin".into()),
            ("ALL_PROXY".into(), "http://127.0.0.1:19099".into()),
        ]);

        // 1) 无 GUI 默认配置：policy_for(Scope::Agent) 与解析器均可用且不 panic。
        winc_editor::proxy::configure(&winc_config::Config::default());
        let default_policy = winc_editor::proxy::policy_for(winc_editor::proxy::Scope::Agent);
        assert!(
            !matches!(default_policy, winc_editor::proxy::ProxyPolicy::Unavailable(_)),
            "headless default policy must remain usable"
        );
        let default_resolved = build_agent_env_resolver(default_policy, shell.clone())
            .expect("default policy resolver")();
        assert_eq!(
            default_resolved.path.as_deref(),
            Some(std::ffi::OsStr::new("/custom/login/bin:/usr/bin:/bin"))
        );

        // 2) 开启自定义代理 A。
        let config_a = winc_config::Config {
            network_proxy: Some("http://127.0.0.1:19001".to_owned()),
            network_no_proxy: Some("localhost,127.0.0.1".to_owned()),
            network_proxy_agent: Some(true),
            ..winc_config::Config::default()
        };
        winc_editor::proxy::configure(&config_a);
        let policy_a = winc_editor::proxy::policy_for(winc_editor::proxy::Scope::Agent);
        let resolved_a =
            build_agent_env_resolver(policy_a, shell.clone()).expect("proxy A resolver")();
        assert!(resolved_a.vars.is_empty());
        assert_eq!(
            resolved_a.remove_vars,
            winc_editor::proxy::ALL_PROXY_VARS
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>()
        );
        for key in winc_editor::proxy::PROXY_VARS {
            assert!(
                resolved_a
                    .override_vars
                    .iter()
                    .any(|(k, v)| k == key && v == "http://127.0.0.1:19001"),
                "missing override {key} for proxy A"
            );
        }

        // 3) 切换自定义代理 B 与自定义 no_proxy。
        let config_b = winc_config::Config {
            network_proxy: Some("http://127.0.0.1:19002".to_owned()),
            network_no_proxy: Some("internal.test,127.0.0.1".to_owned()),
            network_proxy_agent: Some(true),
            ..winc_config::Config::default()
        };
        winc_editor::proxy::configure(&config_b);
        let policy_b = winc_editor::proxy::policy_for(winc_editor::proxy::Scope::Agent);
        let resolved_b =
            build_agent_env_resolver(policy_b, shell.clone()).expect("proxy B resolver")();
        for key in winc_editor::proxy::PROXY_VARS {
            assert!(
                resolved_b
                    .override_vars
                    .iter()
                    .any(|(k, v)| k == key && v == "http://127.0.0.1:19002"),
                "missing override {key} for proxy B"
            );
        }
        assert!(
            resolved_b
                .override_vars
                .iter()
                .any(|(k, v)| k == "no_proxy" && v == "internal.test,127.0.0.1")
        );

        // 4) 关闭 Agent 作用域代理 -> Clear，移除全部 PROXY_VARS。
        let config_off = winc_config::Config {
            network_proxy_agent: Some(false),
            ..config_b
        };
        winc_editor::proxy::configure(&config_off);
        let policy_off = winc_editor::proxy::policy_for(winc_editor::proxy::Scope::Agent);
        assert_eq!(policy_off, winc_editor::proxy::ProxyPolicy::Clear);
        let resolved_off =
            build_agent_env_resolver(policy_off, shell.clone()).expect("clear resolver")();
        assert!(resolved_off.vars.is_empty());
        assert!(resolved_off.override_vars.is_empty());
        assert_eq!(
            resolved_off.remove_vars,
            winc_editor::proxy::PROXY_VARS
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>()
        );

        // 5) 环境变量模式（关闭系统代理与自定义代理）-> Inherit，透传登录 shell 代理变量。
        let config_env = winc_config::Config {
            system_proxy: Some(false),
            network_proxy: None,
            network_proxy_agent: Some(true),
            ..winc_config::Config::default()
        };
        winc_editor::proxy::configure(&config_env);
        let policy_env = winc_editor::proxy::policy_for(winc_editor::proxy::Scope::Agent);
        assert_eq!(policy_env, winc_editor::proxy::ProxyPolicy::Inherit);
        let resolved_env =
            build_agent_env_resolver(policy_env, shell).expect("inherit resolver")();
        assert!(resolved_env.override_vars.is_empty());
        assert!(resolved_env.remove_vars.is_empty());
        assert!(
            resolved_env
                .vars
                .iter()
                .any(|(k, v)| k == "ALL_PROXY" && v == "http://127.0.0.1:19099")
        );

        // 6) SSH 隧道启用但未就绪 -> DefaultProviderFactory 直接返回 NotConnected，不建隧道不回退。
        let config_ssh_stopped = winc_config::Config {
            network_proxy_agent: Some(true),
            network_ssh_proxy: winc_config::SshProxy {
                enabled: Some(true),
                host: Some("unused.invalid".to_owned()),
                auto_start: Some(false),
                ..Default::default()
            },
            ..winc_config::Config::default()
        };
        winc_editor::proxy::configure(&config_ssh_stopped);
        let root = temp_dispatch_dir("proxy-ssh-unavailable");
        let res = DefaultProviderFactory.connect_with_permissions(
            Backend::Codex,
            root.clone(),
            false,
            Arc::new(|| {}),
        );
        let err = match res {
            Ok(_) => panic!("SSH unavailable must not succeed"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), std::io::ErrorKind::NotConnected);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn scheduled_and_dispatch_processes_receive_dynamic_proxy_path_and_permissions() {
        struct DynamicEnvProbeFactory {
            bin_dir: PathBuf,
            executable: PathBuf,
            out_dir: PathBuf,
            seq: std::sync::atomic::AtomicUsize,
            captures: Arc<Mutex<Vec<(Backend, bool, PathBuf)>>>,
        }

        impl ProviderFactory for DynamicEnvProbeFactory {
            fn connect(
                &self,
                backend: Backend,
                root: PathBuf,
                wake: Arc<dyn Fn() + Send + Sync>,
            ) -> std::io::Result<Box<dyn AgentProvider>> {
                self.connect_with_permissions(backend, root, false, wake)
            }

            fn connect_with_permissions(
                &self,
                backend: Backend,
                root: PathBuf,
                skip_permissions: bool,
                wake: Arc<dyn Fn() + Send + Sync>,
            ) -> std::io::Result<Box<dyn AgentProvider>> {
                let idx = self.seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let out_file = self.out_dir.join(format!("capture-{idx}.env"));
                let exe = if backend == Backend::Antigravity {
                    let agy = self.bin_dir.join("agy");
                    write_env_probe_script(&agy, &out_file);
                    None
                } else {
                    write_env_probe_script(&self.executable, &out_file);
                    Some(self.executable.clone())
                };
                let shell = winc_editor::shell::Shell::with_vars(vec![(
                    "PATH".into(),
                    format!("{}:/usr/bin:/bin", self.bin_dir.display()).into(),
                )]);
                let policy = winc_editor::proxy::policy_for(winc_editor::proxy::Scope::Agent);
                let provider = DefaultProviderFactory::connect_with_env_source(
                    backend,
                    root,
                    exe,
                    skip_permissions,
                    policy,
                    shell,
                    wake,
                )?;
                self.captures.lock().unwrap().push((backend, skip_permissions, out_file));
                Ok(provider)
            }
        }

        let _reset = ProxyResetGuard::acquire();
        let dir = temp_dispatch_dir("proxy-e2e");
        let bin_dir = dir.join("bin");
        let out_dir = dir.join("out");
        let repo_codex = dir.join("repo-codex");
        let repo_agy = dir.join("repo-agy");
        let wt_codex = dir.join("wt-codex");
        let wt_agy_off = dir.join("wt-agy-off");
        let wt_agy_ask = dir.join("wt-agy-ask");
        let wt_ssh_fail = dir.join("wt-ssh-fail");
        let bot_root = dir.join("bots");
        let work_dir = dir.join("bot-work");
        for path in [
            &bin_dir,
            &out_dir,
            &repo_codex,
            &repo_agy,
            &wt_codex,
            &wt_agy_off,
            &wt_agy_ask,
            &wt_ssh_fail,
            &bot_root,
            &work_dir,
        ] {
            std::fs::create_dir_all(path).unwrap();
        }
        let state_path = dir.join("ade-state.json");
        let mut state = PersistedState::default();
        state.ui.bots_root = Some(bot_root.clone());
        let bot = crate::types::BotRecord {
            id: "bot-proxy".to_owned(),
            name: "Proxy Bot".to_owned(),
            avatar: None,
            color: None,
            backend: Backend::Codex,
            workspace_dir: Some(work_dir),
            system_prompt: String::new(),
            memory_enabled: false,
            sessions: Vec::new(),
            created_at: 1,
        };
        let paths = BotHomePaths::from_record(&bot_root, &bot);
        std::fs::create_dir_all(&paths.home_dir).unwrap();
        save_bot_schedules(
            &paths.home_dir,
            &[
                ScheduleRecord {
                    id: "s-proxy".to_owned(),
                    title: "Proxy check".to_owned(),
                    prompt: "echo ok".to_owned(),
                    expr: "@every 1h".to_owned(),
                    enabled: true,
                    missed_policy: MissedRunPolicy::Skip,
                },
                ScheduleRecord {
                    id: "s-proxy-ssh".to_owned(),
                    title: "Proxy SSH check".to_owned(),
                    prompt: "echo ok".to_owned(),
                    expr: "@every 1h".to_owned(),
                    enabled: true,
                    missed_policy: MissedRunPolicy::Skip,
                },
            ],
        )
        .unwrap();
        state.bots.push(bot);
        for (repo, name, backend) in [
            (&repo_codex, "repo-codex", Backend::Codex),
            (&repo_agy, "repo-agy", Backend::Antigravity),
        ] {
            state.projects.push(ProjectRecord {
                root: repo.clone(),
                name: name.to_owned(),
                last_opened_at: 1,
                color: None,
                backend: Some(backend),
            });
        }
        save_state(&state_path, &state).unwrap();

        let captures = Arc::new(Mutex::new(Vec::new()));
        let factory = Arc::new(DynamicEnvProbeFactory {
            bin_dir: bin_dir.clone(),
            executable: bin_dir.join("fake-codex"),
            out_dir,
            seq: std::sync::atomic::AtomicUsize::new(0),
            captures: Arc::clone(&captures),
        });
        let mut rt = InProcessTransport::start(
            RuntimeConfig {
                state_path: Some(state_path),
                host_managed_dispatch: false,
            },
            factory,
            || {},
        );
        assert!(rt.snapshot().bots.iter().any(|b| b.id == "bot-proxy"));

        let wait_capture_count = |n: usize| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if captures.lock().unwrap().len() >= n {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
            panic!(
                "expected {n} captures, got {}",
                captures.lock().unwrap().len()
            );
        };

        // 1) 代理 A：定时任务新进程收到 A 与自定义 PATH。
        winc_editor::proxy::configure(&winc_config::Config {
            network_proxy: Some("http://127.0.0.1:19101".to_owned()),
            network_no_proxy: Some("localhost,127.0.0.1".to_owned()),
            network_proxy_agent: Some(true),
            ..winc_config::Config::default()
        });
        rt.send(RuntimeCommand::RunScheduleNow {
            bot_id: "bot-proxy".to_owned(),
            schedule_id: "s-proxy".to_owned(),
        })
        .unwrap();
        wait_capture_count(1);
        let env1 = wait_for_probe_output(&captures.lock().unwrap()[0].2);
        assert_eq!(
            env1.get("http_proxy").map(String::as_str),
            Some("http://127.0.0.1:19101")
        );
        assert_eq!(
            env1.get("HTTPS_PROXY").map(String::as_str),
            Some("http://127.0.0.1:19101")
        );
        assert_eq!(
            env1.get("no_proxy").map(String::as_str),
            Some("localhost,127.0.0.1")
        );
        assert!(env1["PATH"].contains(&bin_dir.display().to_string()));
        assert!(!env1["ARGS"].contains("--dangerously-skip-permissions"));

        // 2) 切换到代理 B：自动派工（Codex + skip 请求）收到 B，且不携带 Antigravity 专属 flag。
        winc_editor::proxy::configure(&winc_config::Config {
            network_proxy: Some("http://127.0.0.1:19102".to_owned()),
            network_no_proxy: Some("internal.local,127.0.0.1".to_owned()),
            network_proxy_agent: Some(true),
            ..winc_config::Config::default()
        });
        rt.send(RuntimeCommand::DispatchTask(dispatch_request(
            &repo_codex,
            "feat/proxy-codex",
            Backend::Codex,
            &wt_codex,
            "check proxy B",
            Some("skip"),
        )))
        .unwrap();
        wait_capture_count(2);
        let env2 = wait_for_probe_output(&captures.lock().unwrap()[1].2);
        assert_eq!(
            env2.get("http_proxy").map(String::as_str),
            Some("http://127.0.0.1:19102")
        );
        assert_eq!(
            env2.get("ALL_PROXY").map(String::as_str),
            Some("http://127.0.0.1:19102")
        );
        assert_eq!(
            env2.get("NO_PROXY").map(String::as_str),
            Some("internal.local,127.0.0.1")
        );
        assert!(!env2["ARGS"].contains("--dangerously-skip-permissions"));

        // 3) 关闭代理（Clear）：Antigravity 自动派工（默认 skip）通过 PATH 命中 fake agy，
        //    带 `--dangerously-skip-permissions` 且无 PROXY_VARS。
        winc_editor::proxy::configure(&winc_config::Config {
            network_proxy: Some("http://127.0.0.1:19102".to_owned()),
            network_proxy_agent: Some(false),
            ..winc_config::Config::default()
        });
        rt.send(RuntimeCommand::DispatchTask(dispatch_request(
            &repo_agy,
            "feat/proxy-agy-off",
            Backend::Antigravity,
            &wt_agy_off,
            "check clear",
            None,
        )))
        .unwrap();
        wait_capture_count(3);
        let env3 = wait_for_probe_output(&captures.lock().unwrap()[2].2);
        for key in winc_editor::proxy::PROXY_VARS {
            assert_eq!(
                env3.get(key).map(String::as_str),
                Some("__UNSET__"),
                "expected {key} unset when proxy disabled"
            );
        }
        assert!(env3["ARGS"].contains("--dangerously-skip-permissions"));
        assert!(env3["PATH"].contains(&bin_dir.display().to_string()));

        // 4) Antigravity 显式 ask 权限不带 `--dangerously-skip-permissions`。
        rt.send(RuntimeCommand::DispatchTask(dispatch_request(
            &repo_agy,
            "feat/proxy-agy-ask",
            Backend::Antigravity,
            &wt_agy_ask,
            "check ask",
            Some("ask"),
        )))
        .unwrap();
        wait_capture_count(4);
        let env4 = wait_for_probe_output(&captures.lock().unwrap()[3].2);
        assert!(!env4["ARGS"].contains("--dangerously-skip-permissions"));

        // 5) SSH 未就绪 -> 定时与自动派工均失败且不启动新进程。
        winc_editor::proxy::configure(&winc_config::Config {
            network_proxy_agent: Some(true),
            network_ssh_proxy: winc_config::SshProxy {
                enabled: Some(true),
                host: Some("unused.invalid".to_owned()),
                auto_start: Some(false),
                ..Default::default()
            },
            ..winc_config::Config::default()
        });
        rt.send(RuntimeCommand::RunScheduleNow {
            bot_id: "bot-proxy".to_owned(),
            schedule_id: "s-proxy-ssh".to_owned(),
        })
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if rt
                .snapshot()
                .schedule_history
                .iter()
                .any(|r| r.status == ScheduleRunStatus::Failed)
            {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            rt.snapshot().schedule_history.iter().any(|r| {
                r.status == ScheduleRunStatus::Failed
                    && r.error_code.as_deref() == Some("connect_failed")
            })
        );
        rt.send(RuntimeCommand::DispatchTask(dispatch_request(
            &repo_codex,
            "feat/proxy-ssh-fail",
            Backend::Codex,
            &wt_ssh_fail,
            "check ssh fail",
            None,
        )))
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if rt
                .snapshot()
                .dispatches
                .iter()
                .any(|d| d.branch == "feat/proxy-ssh-fail" && d.status == DispatchStatus::Failed)
            {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            rt.snapshot()
                .dispatches
                .iter()
                .any(|d| d.branch == "feat/proxy-ssh-fail" && d.status == DispatchStatus::Failed)
        );
        assert_eq!(captures.lock().unwrap().len(), 4);

        rt.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
