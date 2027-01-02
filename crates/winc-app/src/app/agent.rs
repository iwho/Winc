//! Window-owned state and event handling for the native Codex panel.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::{Duration, Instant};

mod actions;
mod attachments;
mod composer;
mod editor;
mod events;
pub(crate) mod execution;
mod follow_up;
mod heights;
mod keyboard;
mod management;
mod memory;
pub(crate) mod pet;
mod revert;
mod scrollbar;
mod sessions;
mod stream;
pub(crate) mod title;
pub(crate) use editor::Link;
pub(crate) use revert::TurnCheckpoint;
use sessions::Catalog;
pub(crate) use sessions::Tab;

use winc_agent::{
    AgentProvider, Approval, ApprovalDecision, Backend, Command, DeltaKind, Elicitation,
    ElicitationFieldKind, ElicitationResponse, ElicitationValue, Event, Failure, Item, ItemKind,
    LineChanges, ModeOption, PermissionMode, Session, SlashCommand, SubmitError, TurnKey,
    TurnStatus,
};
use winc_i18n::t;

use super::*;

/// 为 Agent 子进程解析 `PATH` 与代理环境变量。
///
/// 远端工作区（`is_remote == true`）不注入本机代理地址；本机工作区遵循
/// `winc_editor::proxy::policy_for(Scope::Agent)`，启用 SSH 隧道但未就绪时返回 `Err`。
fn agent_env_resolver(
    shell: winc_editor::shell::Shell,
    is_remote: bool,
) -> Result<impl FnOnce() -> winc_agent::ResolvedEnv + Send + 'static, String> {
    let policy = if is_remote {
        winc_editor::proxy::ProxyPolicy::Inherit
    } else {
        let policy = winc_editor::proxy::policy_for(winc_editor::proxy::Scope::Agent);
        if let winc_editor::proxy::ProxyPolicy::Unavailable(err) = policy {
            return Err(err);
        }
        policy
    };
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
        winc_agent::ResolvedEnv {
            path: shell.path_now(),
            vars: if override_vars.is_empty() && remove_vars.is_empty() {
                shell.proxy_vars_now().unwrap_or_default()
            } else {
                Vec::new()
            },
            override_vars,
            remove_vars,
        }
    })
}

const MIN_WIDTH: f32 = 240.0;
const MAX_CARDS: usize = 10_000;
const MAX_TRANSCRIPT_BYTES: usize = 8 * 1024 * 1024;
const ESTIMATED_HEIGHT: f32 = 52.0;
const MAX_BODY: usize = winc_agent::MAX_PROMPT;
const MAX_OUTPUT: usize = 24 * 1024;
const PARKED_PROVIDER_GRACE: Duration = Duration::from_secs(30);
/// ADE 模式下停放工作区会话的空闲保活时长（30 分钟），优先保证切换工作区秒开不重连。
const SHELL_PARKED_PROVIDER_GRACE: Duration = Duration::from_secs(30 * 60);

pub(crate) const PROCESS_ROW: f32 = 28.0;
/// 统一工具滚动列表内单条收起工具行的默认高度（标题行 + 行间距）。
pub(crate) const TOOL_BOX_ROW_HEIGHT: f32 = winc_theme::TREE_ROW + winc_theme::BUTTON_GAP;
/// 执行过程内统一工具滚动列表默认最多展示的工具行数。
pub(crate) const TOOL_BOX_MAX_ROWS: usize = 5;
/// 执行过程内统一工具滚动列表收起状态的最大高度（5 行工具 + 行间距）。
pub(crate) const TOOL_BOX_MAX_HEIGHT: f32 = TOOL_BOX_MAX_ROWS as f32 * TOOL_BOX_ROW_HEIGHT;
/// 工具框内有工具卡片展开时，允许在 5 行基础高度上额外增加的高度上限，避免一次撑开过多。
pub(crate) const TOOL_BOX_EXPANDED_MAX_EXTRA: f32 = 280.0;
/// 工具框在展开工具卡片时的总高度上限。
pub(crate) const TOOL_BOX_EXPANDED_MAX_HEIGHT: f32 =
    TOOL_BOX_MAX_HEIGHT + TOOL_BOX_EXPANDED_MAX_EXTRA;
pub(crate) const PROCESS_COLLAPSE: Duration = Duration::from_millis(300);

mod panel;
mod panes;
pub(crate) use panes::Split;
mod scroll;
mod transcript;

pub(crate) use panel::*;
pub(crate) use transcript::*;

/// Background events sent back to the window event loop by the Agent subsystem.
#[derive(Debug)]
pub(crate) enum AgentEvent {
    /// A batch of provider events is ready.
    Batch,
    /// Validated a project-local path from an Agent reply.
    Path(PathBuf, Option<PathBuf>, Link, bool),
    /// Background Git worktree listing or creation for the Agent panel completed.
    Worktrees,
    /// Background revert of Agent-modified files completed.
    Reverted {
        root: PathBuf,
        turn: Option<TurnKey>,
        reverted: Vec<PathBuf>,
        failed: Vec<String>,
        backup: Option<String>,
    },
    /// Background pre-turn checkpoint snapshot completed for an Agent turn.
    Checkpoint(PathBuf, TurnKey, TurnCheckpoint),
}

/// Category of a system notification sent by the Agent sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum AgentNotificationKind {
    #[default]
    Completed,
    Approval,
    Input,
}

/// An Agent event (completion, approval, or input request) reopenable from a system notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentNotification {
    pub(crate) kind: AgentNotificationKind,
    pub(crate) body: String,
    pub(crate) workspace: PathBuf,
    pub(crate) session: String,
    pub(crate) backend: Backend,
}

fn backend_from_key(key: &str) -> Backend {
    match key {
        "claude" => Backend::Claude,
        "antigravity" => Backend::Antigravity,
        "opencode" => Backend::OpenCode,
        _ => Backend::Codex,
    }
}

/// 一个工作树停放期间保留的 Agent 界面。
///
/// 面板中的会话、草稿和审批保持原样；非活动且空闲一段时间后的 provider 会被释放，正在执行的
/// provider 继续运行，结果由 [`App::poll_parked_agents`] 收进对应面板。
#[derive(Default)]
pub(crate) struct WorktreeAgentContext {
    primary: Option<Box<Panel>>,
    idle_since: Option<Instant>,
    secondary: Option<Box<Panel>>,
    secondary_idle_since: Option<Instant>,
}

impl WorktreeAgentContext {
    #[cfg(test)]
    fn release_expired_idle_provider(&mut self, now: Instant) {
        self.release_expired_idle_provider_with_grace(now, PARKED_PROVIDER_GRACE);
    }

    fn release_expired_idle_provider_with_grace(&mut self, now: Instant, grace: Duration) {
        for (panel, idle) in [
            (&mut self.primary, &mut self.idle_since),
            (&mut self.secondary, &mut self.secondary_idle_since),
        ] {
            let Some(panel) = panel else { continue };
            if panel.provider.is_none() || panel.any_active() {
                *idle = None;
            } else if now.saturating_duration_since(*idle.get_or_insert(now)) >= grace {
                panel.provider = None;
                panel.provider_skip_permissions = None;
                *idle = None;
            }
        }
    }

    #[cfg(test)]
    fn next_provider_release(&self) -> Option<Instant> {
        self.next_provider_release_with_grace(PARKED_PROVIDER_GRACE)
    }

    fn next_provider_release_with_grace(&self, grace: Duration) -> Option<Instant> {
        [self.idle_since, self.secondary_idle_since]
            .into_iter()
            .flatten()
            .map(|idle| idle + grace)
            .min()
    }

    pub(crate) fn template(&self) -> Option<(bool, Backend)> {
        self.primary
            .as_deref()
            .map(|panel| (panel.shown, panel.backend))
    }

    fn state(&self) -> WorktreeAgentState {
        self.primary
            .as_deref()
            .map_or(WorktreeAgentState::Idle, Panel::workspace_state)
            .combine(self.secondary.as_deref())
    }

    #[cfg(test)]
    fn new(primary: Option<Box<Panel>>) -> Self {
        Self {
            primary,
            ..Self::default()
        }
    }
}

fn resolve_dispatch_permissions(
    backend: Backend,
    raw: Option<&str>,
) -> Result<(PermissionMode, bool), String> {
    match raw {
        None => Ok((PermissionMode::FullAccess, backend == Backend::Antigravity)),
        Some(value) => match value.trim().to_ascii_lowercase().as_str() {
            "ask" => Ok((PermissionMode::Ask, false)),
            "auto" => Ok((PermissionMode::AutoReview, false)),
            "full" => Ok((PermissionMode::FullAccess, false)),
            "skip" => Ok((PermissionMode::FullAccess, true)),
            other => Err(format!(
                "invalid dispatch permissions '{other}': expected ask, auto, full, or skip"
            )),
        },
    }
}

#[cfg(test)]
type TestDispatchConnector =
    Box<dyn FnMut(Backend, &Path, bool) -> std::io::Result<Box<dyn AgentProvider>>>;

#[cfg(test)]
thread_local! {
    static TEST_DISPATCH_CONNECTOR: std::cell::RefCell<Option<TestDispatchConnector>> =
        std::cell::RefCell::new(None);
}

#[cfg(test)]
fn try_test_dispatch_connect(
    backend: Backend,
    worktree: &Path,
    skip_permissions: bool,
) -> Option<std::io::Result<Box<dyn AgentProvider>>> {
    TEST_DISPATCH_CONNECTOR.with(|cell| {
        cell.borrow_mut()
            .as_mut()
            .map(|hook| hook(backend, worktree, skip_permissions))
    })
}

#[cfg(not(test))]
fn try_test_dispatch_connect(
    _backend: Backend,
    _worktree: &Path,
    _skip_permissions: bool,
) -> Option<std::io::Result<Box<dyn AgentProvider>>> {
    None
}

fn pick_antigravity_dispatch_slot<'a>(
    root_panel: &'a mut Panel,
    worktree: &Path,
    target_skip: bool,
) -> &'a mut Panel {
    enum SlotChoice {
        Extra(usize),
        Root,
        Parked,
        NewExtra,
    }
    let choice = if let Some(idx) = root_panel
        .dispatch_antigravity_panels
        .iter()
        .position(|p| !p.has_manual_activity() && p.antigravity_dispatch_compatible(target_skip))
    {
        SlotChoice::Extra(idx)
    } else if root_panel.backend == Backend::Antigravity
        && !root_panel.has_manual_activity()
        && root_panel.antigravity_dispatch_compatible(target_skip)
    {
        SlotChoice::Root
    } else if root_panel
        .parked_backends
        .get(&Backend::Antigravity)
        .is_some_and(|p| {
            !p.has_manual_activity() && p.antigravity_dispatch_compatible(target_skip)
        })
    {
        SlotChoice::Parked
    } else {
        SlotChoice::NewExtra
    };
    match choice {
        SlotChoice::Extra(idx) => root_panel.dispatch_antigravity_panels[idx].as_mut(),
        SlotChoice::Root => root_panel,
        SlotChoice::Parked => root_panel
            .parked_backends
            .get_mut(&Backend::Antigravity)
            .expect("checked antigravity parked backend")
            .as_mut(),
        SlotChoice::NewExtra => {
            let mut p = Panel::new();
            p.backend = Backend::Antigravity;
            p.root = Some(worktree.to_path_buf());
            p.workspace_root = Some(worktree.to_path_buf());
            p.selected_worktree = Some(worktree.to_path_buf());
            p.standalone = false;
            p.shown = true;
            p.auto_create_session = false;
            p.antigravity_skip_permissions = target_skip;
            root_panel.dispatch_antigravity_panels.push(Box::new(p));
            root_panel
                .dispatch_antigravity_panels
                .last_mut()
                .expect("just pushed")
                .as_mut()
        }
    }
}

impl App {
    /// 当前面板和后台工作树中是否有尚未结束的 Agent 操作。
    pub(in crate::app) fn agent_busy_on_quit(&self) -> bool {
        self.agent
            .iter()
            .chain(&self.agent_split.peer)
            .chain(
                self.worktree_agents
                    .values()
                    .chain(self.bot_agents.values())
                    .flat_map(|context| context.primary.iter().chain(&context.secondary)),
            )
            .any(|panel| {
                panel.has_active_task()
                    || panel
                        .parked_backends
                        .values()
                        .chain(panel.dispatch_antigravity_panels.iter())
                        .any(|parked| parked.has_active_task())
            })
    }

    /// 让 Agent 审阅锁跟随侧边栏的显示状态。
    ///
    /// 复用编辑器已有的全局只读能力，不向 `winc-editor` 引入 Agent 专属状态。判断的是侧边栏
    /// 实际有没有画出来：关掉 Agent 模块、把 Git 面板放到最大，或窗口窄到放不下时，审阅锁都
    /// 应当解除，否则没有侧边栏的工作区仍会无法编辑。
    pub(in crate::app) fn sync_agent_guard(&mut self) {
        // ADE 外壳模式下审阅区与编辑器有各自独立的只读/读写模式，不再因 Agent 面板可见而强制锁死编辑器与文件树。
        let visible =
            self.shell.is_none() && self.agent_enabled() && self.agent_rects().body.w > 0.0;
        let locked = self.config.agent_read_only_while_open.unwrap_or(true) && visible;
        let Some(panel) = &mut self.agent else {
            return;
        };
        if locked {
            if panel.review_guard_previous_all_locked.is_none() {
                panel.review_guard_previous_all_locked = Some(self.editor.all_locked());
                self.editor.set_all_locked(true);
                self.reset_blink();
            }
        } else if let Some(previous) = panel.review_guard_previous_all_locked.take() {
            panel.review_guard_unlocked = false;
            self.editor.set_all_locked(previous);
            self.reset_blink();
        }
    }

    /// Agent 临时审阅锁是否正在阻止手动修改工作区。
    pub(in crate::app) fn agent_guard_active(&self) -> bool {
        self.agent.as_ref().is_some_and(|panel| {
            panel.review_guard_previous_all_locked.is_some() && !panel.review_guard_unlocked
        })
    }

    /// 在状态栏中显式切换本次 Agent 审阅的工作区锁。
    pub(in crate::app) fn set_agent_review_lock(&mut self, locked: bool) -> bool {
        let Some(panel) = self
            .agent
            .as_mut()
            .filter(|panel| panel.review_guard_previous_all_locked.is_some())
        else {
            return false;
        };
        panel.review_guard_unlocked = !locked;
        self.editor.set_all_locked(locked);
        self.reset_blink();
        self.request_redraw();
        true
    }

    /// 当前 Agent 审阅锁是否阻止手动修改工作区；阻止时给出可操作提示。
    pub(in crate::app) fn agent_guard_blocks(&mut self) -> bool {
        if !self.agent_guard_active() {
            return false;
        }
        self.flash(t!("agent-review-locked"));
        true
    }

    pub(in crate::app) fn on_agent_event(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::Batch => {
                self.poll_agent();
                self.poll_parked_agents();
            }
            AgentEvent::Path(root, real, link, diff) => {
                self.finish_agent_link(root, real, link, diff);
            }
            AgentEvent::Worktrees => self.poll_agent_worktrees(),
            AgentEvent::Reverted {
                root,
                turn,
                reverted,
                failed,
                backup,
            } => self.finish_agent_revert(root, turn, reverted, failed, backup),
            AgentEvent::Checkpoint(root, turn, checkpoint) => {
                self.store_agent_checkpoint(root, turn, checkpoint);
            }
        }
    }

    /// 收起当前 Agent 面板，留待对应工作树再次选中时恢复。
    pub(crate) fn take_agent_context(&mut self) -> WorktreeAgentContext {
        self.focus_primary_agent();
        WorktreeAgentContext {
            primary: self.agent.take(),
            secondary: self.agent_split.peer.take(),
            ..WorktreeAgentContext::default()
        }
    }

    fn parked_provider_grace(&self) -> Duration {
        if self.shell.is_some() {
            SHELL_PARKED_PROVIDER_GRACE
        } else {
            PARKED_PROVIDER_GRACE
        }
    }

    /// 把一个工作树的 Agent 面板停放到窗口内；空闲连接保留一段宽限期后再释放。
    pub(crate) fn park_agent_context(&mut self, root: PathBuf, mut context: WorktreeAgentContext) {
        let grace = self.parked_provider_grace();
        context.release_expired_idle_provider_with_grace(Instant::now(), grace);
        self.worktree_agents.insert(root, context);
    }

    /// ADE 模式下停放当前面板到 `(workspace_root, owner_bot_id)` 对应的槽位。
    fn park_current_shell_panel(&mut self) {
        let Some(prev_root) = self.agent.as_ref().and_then(|p| p.workspace_root.clone()) else {
            return;
        };
        let owner_bot_id = self.agent.as_ref().and_then(|p| p.owner_bot_id.clone());
        let mut ctx = self.take_agent_context();
        if let Some(bot_id) = owner_bot_id {
            let grace = self.parked_provider_grace();
            ctx.release_expired_idle_provider_with_grace(Instant::now(), grace);
            self.bot_agents.insert((prev_root, bot_id), ctx);
        } else {
            self.park_agent_context(prev_root, ctx);
        }
    }

    /// ADE 模式下从 `(target, bot_id)` 对应的槽位换入面板；不存在时按模板创建空面板。
    fn restore_shell_panel(
        &mut self,
        target: &Path,
        bot_id: Option<&str>,
        template: Option<(bool, Backend)>,
    ) {
        let mut context = match bot_id {
            Some(id) => self
                .bot_agents
                .remove(&(target.to_path_buf(), id.to_owned()))
                .unwrap_or_default(),
            None => self.worktree_agents.remove(target).unwrap_or_default(),
        };
        self.agent = context.primary.take();
        self.agent_split.peer = context.secondary.take();
        if self.agent.is_none()
            && let Some((shown, backend)) = template
        {
            let mut panel = Box::new(Panel::new());
            panel.shown = shown;
            panel.backend = backend;
            panel.workspace_root = Some(target.to_path_buf());
            panel.selected_worktree = Some(target.to_path_buf());
            panel.owner_bot_id = bot_id.map(str::to_owned);
            self.agent = Some(panel);
        } else if let Some(panel) = self.agent.as_mut() {
            panel.owner_bot_id = bot_id.map(str::to_owned);
        }
    }

    /// 换入目标工作树的 Agent 面板；第一次进入时沿用当前面板的显示方式和后端。
    pub(crate) fn restore_agent_context(
        &mut self,
        target: &Path,
        template: Option<(bool, Backend)>,
    ) {
        let mut context = self.worktree_agents.remove(target).unwrap_or_default();
        self.agent = context.primary.take();
        self.agent_split.peer = context.secondary.take();
        if self.agent.is_none()
            && let Some((shown, backend)) = template
        {
            let mut panel = Box::new(Panel::new());
            panel.shown = shown;
            panel.backend = backend;
            if self.shell.is_some() {
                panel.workspace_root = Some(target.to_path_buf());
                panel.selected_worktree = Some(target.to_path_buf());
            }
            self.agent = Some(panel);
        }
        // ADE 模式下交由 mount_shell_agent 统一先初始化乐观 Tab 再按需连接，避免竞态重连到旧工作区。
        if self.shell.is_none()
            && self
                .agent
                .as_deref()
                .is_some_and(|panel| panel.provider.is_none() && panel.shown)
        {
            self.connect_agent();
        }
        self.ensure_agent_peer();
    }

    /// Returns the Agent state retained for one worktree, including parked running sessions.
    pub(crate) fn agent_worktree_state(&self, target: &Path) -> WorktreeAgentState {
        if self
            .editor
            .root()
            .is_some_and(|root| winc_editor::same_folder(root, target))
        {
            return self
                .agent
                .as_deref()
                .map_or(WorktreeAgentState::Idle, Panel::workspace_state)
                .combine(self.agent_split.peer.as_deref());
        }
        self.worktree_agents
            .iter()
            .find(|(root, _)| winc_editor::same_folder(root, target))
            .map_or(WorktreeAgentState::Idle, |(_, context)| context.state())
    }

    pub(crate) fn current_agent_workspace_is(&self, target: &Path) -> bool {
        self.editor
            .root()
            .or_else(|| self.agent.as_ref()?.root.as_deref())
            .is_some_and(|root| winc_editor::same_folder(root, target))
    }

    /// Whether this window retains the editor or Agent state for `target`.
    pub(crate) fn owns_agent_workspace(&self, target: &Path) -> bool {
        self.current_agent_workspace_is(target)
            || self
                .worktree_contexts
                .keys()
                .any(|root| winc_editor::same_folder(root, target))
            || self
                .worktree_agents
                .keys()
                .any(|root| winc_editor::same_folder(root, target))
    }

    pub(in crate::app) fn can_prepare_cli_test(&self) -> bool {
        self.ime.field_preedit.is_empty()
            && self.agent.as_ref().is_some_and(|p| {
                p.shown
                    && p.tab == Tab::Chat
                    && p.connection == Connection::Ready
                    && p.current().is_some_and(|s| {
                        s.loaded
                            && s.send_request.is_none()
                            && s.stop_request.is_none()
                            && s.compact_request.is_none()
                            && !s.pending_restore.send_after_restore
                    })
                    && !p.busy()
                    && p.opening.is_none()
                    && !p.pending_new_session
                    && !p.workspace_prompt_open()
                    && !p.editing_queue()
                    && !p.in_follow_up()
                    && p.approval().is_none()
                    && p.elicitation().is_none()
                    && p.field.text().is_empty()
                    && p.attachments.is_empty()
                    && p.images.is_empty()
            })
    }

    pub(in crate::app) fn prepare_cli_test(&mut self) {
        if !self.can_prepare_cli_test() {
            return;
        }
        if let Some(p) = self.agent.as_mut() {
            p.field.set_text(t!("agent-health-prompt"));
            p.completion = composer::Completion::default();
            self.focus = Focus::Agent;
            self.request_redraw();
        }
    }

    pub(crate) fn cli_health(&self, backend: winc_agent::Backend) -> &'static str {
        let panel = self
            .agent
            .iter()
            .chain(&self.agent_split.peer)
            .chain(
                self.worktree_agents
                    .values()
                    .chain(self.bot_agents.values())
                    .flat_map(|ctx| ctx.primary.iter().chain(&ctx.secondary)),
            )
            .flat_map(|p| {
                std::iter::once(p)
                    .chain(p.parked_backends.values())
                    .chain(&p.dispatch_antigravity_panels)
            })
            .find(|p| {
                p.backend == backend
                    && (p.provider.is_some()
                        || p.waiting_for_proxy
                        || p.error.is_some()
                        || p.connection == Connection::Login)
            });
        if let Some(p) = panel {
            if p.waiting_for_proxy {
                return t!("agent-health-offline");
            }
            return match p.connection {
                Connection::Login => t!("agent-health-auth"),
                Connection::Connecting => t!("agent-health-connecting"),
                Connection::Unavailable => t!("agent-health-error"),
                Connection::Ready if p.error.is_some() => t!("agent-health-error"),
                Connection::Ready if p.approval().is_some() => t!("agent-awaiting"),
                Connection::Ready if p.elicitation().is_some() => t!("agent-awaiting-input"),
                Connection::Ready if p.busy() => p.progress_label(Instant::now()),
                Connection::Ready
                    if p.current()
                        .is_some_and(|c| c.status == Some(TurnStatus::Completed)) =>
                {
                    t!("agent-health-complete")
                }
                Connection::Ready => t!("agent-health-connected"),
            };
        }
        if winc_agent::cli_present(backend, self.config.agent_executable.as_deref()) {
            t!("agent-health-found")
        } else {
            t!("agent-health-missing")
        }
    }

    /// A parked conversation can still own a pending approval in the original window.
    pub(crate) fn retains_agent_session(&self, notice: &AgentNotification) -> bool {
        let contains = |panel: &Panel| {
            std::iter::once(panel)
                .chain(panel.parked_backends.values().map(Box::as_ref))
                .chain(panel.dispatch_antigravity_panels.iter().map(Box::as_ref))
                .any(|p| {
                    p.backend == notice.backend && p.conversations.contains_key(&notice.session)
                })
        };
        let (primary, secondary) = if self.current_agent_workspace_is(&notice.workspace)
            && (self.agent.as_deref().is_some_and(contains)
                || self.agent_split.peer.as_deref().is_some_and(contains))
        {
            (self.agent.as_deref(), self.agent_split.peer.as_deref())
        } else if let Some((_, context)) = self
            .worktree_agents
            .iter()
            .find(|(path, _)| winc_editor::same_folder(path, &notice.workspace))
            .filter(|(_, context)| context.primary.as_deref().is_some_and(contains))
        {
            (context.primary.as_deref(), context.secondary.as_deref())
        } else if let Some((_, context)) = self
            .bot_agents
            .iter()
            .find(|((path, _), _)| winc_editor::same_folder(path, &notice.workspace))
            .filter(|(_, context)| context.primary.as_deref().is_some_and(contains))
        {
            (context.primary.as_deref(), context.secondary.as_deref())
        } else {
            return false;
        };
        primary.is_some_and(contains) || secondary.is_some_and(contains)
    }

    /// Restores the workspace and Agent conversation referenced by a notification.
    pub(crate) fn focus_agent_notification(&mut self, notification: &AgentNotification) {
        if !self.current_agent_workspace_is(&notification.workspace) {
            // Use the stored key even when the notification uses a different spelling of the path.
            let target = self
                .worktree_agents
                .keys()
                .chain(self.worktree_contexts.keys())
                .find(|root| winc_editor::same_folder(root, &notification.workspace))
                .cloned();
            self.switch_worktree(target.as_deref().unwrap_or(&notification.workspace));
            if !self.current_agent_workspace_is(&notification.workspace) {
                return;
            }
        }
        if !self.agent.as_ref().is_some_and(|panel| panel.shown) {
            self.toggle_agent();
        }
        if self.agent_split.peer.as_ref().is_some_and(|panel| {
            panel.backend == notification.backend
                && panel.conversations.contains_key(&notification.session)
        }) && !self
            .agent
            .as_ref()
            .is_some_and(|panel| panel.conversations.contains_key(&notification.session))
        {
            self.agent_split.open = true;
            self.ensure_agent_peer();
            self.swap_agent_panes();
            self.relayout();
        }
        let swapped_dispatch = notification.backend == Backend::Antigravity
            && self.swap_dispatch_antigravity_panel_for_session(&notification.session);
        if !swapped_dispatch
            && self
                .agent
                .as_ref()
                .is_some_and(|panel| panel.backend != notification.backend)
        {
            self.choose_agent_backend(notification.backend);
        }
        if let Some(panel) = &mut self.agent {
            let known = panel.conversations.contains_key(&notification.session);
            panel.select(notification.session.clone());
            if !known && panel.connection == Connection::Ready {
                panel.choose(notification.session.clone());
            }
        }
        self.sync_antigravity_permission_pool_for_selected();
        self.focus = Focus::Agent;
        self.reveal_current_project();
        self.request_redraw();
    }

    /// 收取停放中的运行任务的结果；任务结束并经过空闲宽限期后释放对应 provider。
    fn poll_parked_agents(&mut self) {
        let mut notices = Vec::new();
        let mut hidden_approval = None;
        let mut checkpoints = Vec::new();
        let mut status_changed = false;
        for context in self
            .worktree_agents
            .values_mut()
            .chain(self.bot_agents.values_mut())
        {
            let previous = context.state();
            for panel in context.primary.iter_mut().chain(&mut context.secondary) {
                let mut parked_backends = std::mem::take(&mut panel.parked_backends);
                let mut dispatch_panels = std::mem::take(&mut panel.dispatch_antigravity_panels);
                for p in std::iter::once(panel.as_mut())
                    .chain(parked_backends.values_mut().map(Box::as_mut))
                    .chain(dispatch_panels.iter_mut().map(Box::as_mut))
                {
                    let Some(provider) = p.provider.as_mut() else {
                        continue;
                    };
                    for event in provider.drain() {
                        notices.extend(p.completion_notice(&event, false));
                        notices.extend(p.attention_notice(&event, false));
                        if matches!(event, Event::Approval(_) | Event::Elicitation(_)) {
                            hidden_approval = Some(p.backend.name());
                        }
                        if let Event::TurnStarted(_, turn) = &event
                            && !p.standalone
                            && p.follow_up.as_ref() != Some(&turn.session)
                            && let Some(root) = p.root.as_ref()
                            && !winc_backend::is_remote(root)
                            && p.conversations
                                .get(&turn.session)
                                .is_some_and(|session| !session.turn_checkpoints.contains_key(turn))
                        {
                            checkpoints.push((root.clone(), turn.clone()));
                        }
                        p.ingest_event(event, false);
                    }
                    p.poll_follow_up();
                    p.limit_transcripts();
                }
                panel.parked_backends = parked_backends;
                panel.dispatch_antigravity_panels = dispatch_panels;
            }
            context.release_expired_idle_provider_with_grace(
                Instant::now(),
                if self.shell.is_some() {
                    SHELL_PARKED_PROVIDER_GRACE
                } else {
                    PARKED_PROVIDER_GRACE
                },
            );
            status_changed |= context.state() != previous;
        }
        if status_changed {
            self.request_redraw();
        }
        if !notices.is_empty() {
            self.publish_agent_notifications(notices);
        }
        if let Some(name) = hidden_approval {
            self.flash(t!("agent-hidden-approval", name = name));
        }
        for (root, turn) in checkpoints {
            self.capture_agent_checkpoint(root, turn);
        }
    }

    fn publish_agent_notifications(&mut self, notices: Vec<AgentNotification>) {
        if !self.window.focused
            && notices
                .iter()
                .any(|notice| notice.kind == AgentNotificationKind::Completed)
        {
            self.window.unread_agent_completion = true;
        }
        let Some(proxy) = self.link.proxy.clone() else {
            return;
        };
        let app_name = self.about_brand().product_name();
        for notice in notices {
            let proxy = proxy.clone();
            let (title, open) = match notice.kind {
                AgentNotificationKind::Completed => (
                    t!("agent-notification-completed", app = app_name),
                    t!("agent-notification-open").to_owned(),
                ),
                AgentNotificationKind::Approval => (
                    t!("agent-notification-approval", app = app_name),
                    t!("agent-notification-review").to_owned(),
                ),
                AgentNotificationKind::Input => (
                    t!("agent-notification-input", app = app_name),
                    t!("agent-notification-respond").to_owned(),
                ),
            };
            let body = notice.body.clone();
            let _ = std::thread::Builder::new()
                .name("agent-notification".into())
                .spawn(move || {
                    #[cfg(target_os = "macos")]
                    {
                        // Register the sender before show() can look for the "use_default" app.
                        static REGISTERED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
                        if !*REGISTERED
                            .get_or_init(|| notify_rust::set_application("com.deeix.winc").is_ok())
                        {
                            return;
                        }
                    }
                    let Ok(handle) = notify_rust::Notification::new()
                        .appname("Winc")
                        .summary(&title)
                        .body(&body)
                        .action("default", &open)
                        .show()
                    else {
                        return;
                    };
                    let _ =
                        handle.wait_for_response(|response: &notify_rust::NotificationResponse| {
                            let open = match response {
                                notify_rust::NotificationResponse::Default => true,
                                notify_rust::NotificationResponse::Action(action) => {
                                    action == "default"
                                }
                                _ => false,
                            };
                            if open {
                                let _ = proxy.send_event(UserEvent::AgentNotification(notice));
                            }
                        });
                });
        }
    }

    pub(in crate::app) fn on_agent_finished(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::Worktrees => self.poll_agent_worktrees(),
            other => debug_assert!(false, "{other:?} 不是后台任务做完的事件"),
        }
    }

    pub(crate) fn agent_enabled(&self) -> bool {
        self.config.agent_enabled.unwrap_or(true)
    }

    /// 返回当前工作区及其正在写入的 Agent 会话数。
    pub(crate) fn agent_writers(&self) -> Option<(&Path, usize)> {
        let panel = self.agent.as_ref()?;
        let root = panel.root.as_deref()?;
        let writers = self
            .agent
            .iter()
            .chain(&self.agent_split.peer)
            .filter(|panel| panel.root.as_deref() == Some(root))
            .map(|panel| panel.writer_count())
            .sum();
        Some((root, writers))
    }

    pub(crate) fn set_agent_parallel(&mut self, parallel: bool) {
        // ADE 外壳下允许同一工作区无限并行多会话，多写控制交由用户自行管理。
        let parallel = if self.shell.is_some() {
            false
        } else {
            parallel
        };
        let mut redraw = false;
        for panel in self.agent.iter_mut().chain(&mut self.agent_split.peer) {
            if panel.workspace_parallel != parallel {
                panel.workspace_parallel = parallel;
                redraw |= panel.shown;
            }
        }
        if redraw {
            self.request_redraw();
        }
    }

    pub(super) fn close_agent(&mut self) {
        if let Some(previous) = self
            .agent
            .as_mut()
            .and_then(|panel| panel.review_guard_previous_all_locked.take())
        {
            self.editor.set_all_locked(previous);
            self.reset_blink();
        }
        self.agent.take();
        self.agent_split = Split::default();
        if self.focus == Focus::Agent {
            self.focus = Focus::Editor;
            self.ime.field_preedit.clear();
        }
    }

    pub(super) fn toggle_agent(&mut self) {
        if !self.agent_enabled() {
            self.flash(t!("agent-disabled"));
            return;
        }
        self.focus_primary_agent();
        let mut continues = None;
        if let Some(panel) = &mut self.agent
            && panel.shown
        {
            panel.shown = false;
            if let Some(peer) = &mut self.agent_split.peer {
                peer.shown = false;
                peer.flush_all_streams();
                peer.clear_render_caches();
            }
            self.agent_pet.hide();
            if matches!(self.pointer.drag, Drag::AgentPet(_)) {
                self.pointer.drag = Drag::None;
            }
            panel.permissions_open = false;
            panel.worktree_open = false;
            panel.hide_scrollbar();
            panel.flush_all_streams();
            panel.clear_render_caches();
            if self.focus == Focus::Agent {
                self.focus = Focus::Editor;
                self.ime.field_preedit.clear();
            }
            if panel.any_active() {
                continues = Some(t!("agent-continues", name = panel.backend.name()));
            } else if panel.backend == Backend::Codex && panel.follow_up.is_none() {
                panel.provider = None;
                panel.provider_skip_permissions = None;
            }
        } else {
            let panel = self.agent.get_or_insert_with(|| Box::new(Panel::new()));
            panel.shown = true;
            panel.permissions = self.state.agent_permissions;
            panel.apply_saved_preferences(&self.state);
            if panel.provider.is_none() {
                self.connect_agent();
            }
            self.focus = Focus::Agent;
            self.reset_blink();
        }
        self.ensure_agent_peer();
        if let Some(message) = continues {
            self.flash(message);
        }
        self.relayout();
        self.request_redraw();
    }

    /// 供反转控制外壳（如 `winc-ade`）将原生 `winc-agent` 面板完整挂载到指定工作树（普通 thread 作用域）。
    pub(in crate::app) fn mount_shell_agent(
        &mut self,
        worktree: PathBuf,
        backend_key: Option<&str>,
        system_prompt: Option<String>,
    ) {
        self.mount_shell_agent_scoped(worktree, None, backend_key, system_prompt);
    }

    /// 供反转控制外壳按 `(worktree, bot_id)` 独立作用域挂载原生 `winc-agent` 面板，
    /// 保证 Bot 会话与普通工作区 thread 拥有各自独立的停放面板与 Tab 栏。
    pub(in crate::app) fn mount_shell_agent_scoped(
        &mut self,
        worktree: PathBuf,
        bot_id: Option<String>,
        backend_key: Option<&str>,
        system_prompt: Option<String>,
    ) {
        if self.shell_external.active {
            self.leave_shell_external_workspace(false);
        }
        if !self.agent_enabled() {
            return;
        }
        let requested_backend = backend_key.map(|key| match key {
            "claude" => Backend::Claude,
            "antigravity" => Backend::Antigravity,
            "opencode" => Backend::OpenCode,
            _ => Backend::Codex,
        });
        let same_scope = self.agent.as_ref().is_some_and(|p| {
            p.workspace_root.as_ref() == Some(&worktree) && p.owner_bot_id == bot_id
        });
        let template = requested_backend
            .map(|b| (true, b))
            .or_else(|| self.agent.as_ref().map(|p| (p.shown, p.backend)));
        if !same_scope {
            self.park_current_shell_panel();
            self.restore_shell_panel(&worktree, bot_id.as_deref(), template);
        }
        let panel = self.agent.get_or_insert_with(|| Box::new(Panel::new()));
        let root_mismatch = panel.workspace_root.as_ref() != Some(&worktree);
        panel.owner_bot_id = bot_id.clone();
        panel.workspace_root = Some(worktree.clone());
        panel.selected_worktree = Some(worktree.clone());
        panel.standalone = false;
        panel.shown = true;
        panel.auto_create_session = false;
        panel.permissions = self.state.agent_permissions;
        panel.apply_saved_preferences(&self.state);
        // 若已有会话或停放后端，切换后端必须走 choose_agent_backend 正确换入/换出停放面板，
        // 避免直接覆盖 panel.backend 导致会话列表错配或误触发新建会话。
        let has_sessions = !panel.conversations.is_empty()
            || !panel.parked_backends.is_empty()
            || !panel.dispatch_antigravity_panels.is_empty();
        let mut backend_changed_in_place = false;
        let mut switched_via_park = false;
        if let Some(backend) = requested_backend
            && panel.backend != backend
        {
            if has_sessions {
                switched_via_park = true;
            } else {
                panel.backend = backend;
                backend_changed_in_place = true;
            }
        }
        // 先同步经典 Winc 右侧功能栏（文件树 / 全局搜索 / Git 提交）到当前工作树，
        // 确保后续 connect_agent / choose_agent_backend 看到的是目标工作树而非上一个工作树。
        if self.editor.workspace.as_ref().map(|w| w.root.as_path()) != Some(worktree.as_path()) {
            self.register_exclude(&worktree);
            let opened = match self.link.proxy {
                Some(_) => self.editor.open_folder_later(&worktree),
                None => self.editor.open_folder(&worktree),
            };
            if opened.is_ok() {
                self.reset_folder_views();
                self.watch_folder();
                self.panels.sidebar.visible = true;
            }
        }
        if switched_via_park {
            let backend = requested_backend.expect("checked above");
            self.choose_agent_backend(backend);
            if let Some(panel) = self.agent.as_mut() {
                panel.owner_bot_id = bot_id.clone();
                panel.workspace_root = Some(worktree.clone());
                panel.selected_worktree = Some(worktree.clone());
                panel.standalone = false;
                panel.shown = true;
                panel.auto_create_session = false;
                panel.permissions = self.state.agent_permissions;
                panel.apply_saved_preferences(&self.state);
            }
        }
        let panel = self.agent.as_mut().expect("active agent");
        if panel.conversations.is_empty()
            && panel
                .parked_backends
                .values()
                .chain(panel.dispatch_antigravity_panels.iter())
                .all(|parked| parked.conversations.is_empty())
            && !panel.pending_new_session
            && !panel.opening.is_some_and(|o| o.is_new)
            && let Some(prompt) = system_prompt.filter(|s| !s.trim().is_empty())
        {
            panel.pending_system_prompt = Some(prompt);
        }
        let needs_connect = if switched_via_park {
            false
        } else {
            root_mismatch || backend_changed_in_place || panel.provider.is_none()
        };
        if needs_connect {
            self.connect_agent();
        }
        self.focus = Focus::Agent;
        self.reset_blink();
        self.request_redraw();
    }

    /// 供反转控制外壳隐藏原生 `winc-agent` 面板（后台任务继续运行）。
    pub(in crate::app) fn hide_shell_agent(&mut self) {
        if let Some(panel) = &mut self.agent {
            panel.shown = false;
            panel.rects = PanelRects::default();
            panel.permissions_open = false;
            panel.worktree_open = false;
            panel.hide_scrollbar();
        }
        self.agent_pet.hide();
        if self.focus == Focus::Agent {
            self.focus = Focus::Editor;
            self.ime.field_preedit.clear();
        }
    }

    /// 供反转控制外壳将焦点从原生 `winc-agent` 面板移开（例如点击左侧搜索框）。
    pub(in crate::app) fn blur_shell_agent(&mut self) {
        if self.focus == Focus::Agent {
            self.focus = Focus::Editor;
            self.ime.field_preedit.clear();
        }
    }

    /// 供反转控制外壳在启动或首次打开工作树时恢复持久化会话标签与真实客户端 session ID。
    ///
    /// 会为每个已保存标签建立未加载的占位 `Conversation`（保留原始 `order` 与 `title`），
    /// 并对激活标签对应的后端发起连接；`Event::Ready` 到达后会自动发送 `Command::Resume(session_id)`
    /// 拉回历史对话记录。其余标签在用户点击时再按需连接并恢复。
    pub(in crate::app) fn restore_shell_tabs(
        &mut self,
        worktree: PathBuf,
        bot_id: Option<String>,
        tabs: Vec<crate::shell::ShellSavedTab>,
    ) {
        if !self.agent_enabled() {
            return;
        }
        let tabs: Vec<_> = tabs
            .into_iter()
            .filter(|t| t.bot_id == bot_id)
            .collect();
        if tabs.is_empty() {
            self.mount_shell_agent_scoped(worktree, bot_id, None, None);
            return;
        }
        let active_tab = tabs
            .iter()
            .find(|t| t.active)
            .or_else(|| tabs.last())
            .cloned()
            .expect("tabs is non-empty");
        let active_backend = backend_from_key(&active_tab.backend_key);

        let same_scope = self.agent.as_ref().is_some_and(|p| {
            p.workspace_root.as_ref() == Some(&worktree) && p.owner_bot_id == bot_id
        });
        if !same_scope {
            self.park_current_shell_panel();
            self.restore_shell_panel(&worktree, bot_id.as_deref(), Some((true, active_backend)));
        }

        let panel = self.agent.get_or_insert_with(|| Box::new(Panel::new()));
        // 若该作用域已有实时会话，不覆盖。
        if !panel.conversations.is_empty()
            || !panel.parked_backends.is_empty()
            || !panel.dispatch_antigravity_panels.is_empty()
        {
            self.mount_shell_agent_scoped(worktree, bot_id, Some(active_backend.key()), None);
            return;
        }
        panel.owner_bot_id = bot_id.clone();
        panel.backend = active_backend;
        panel.root = Some(worktree.clone());
        panel.workspace_root = Some(worktree.clone());
        panel.selected_worktree = Some(worktree.clone());
        panel.standalone = false;
        panel.shown = true;
        panel.auto_create_session = false;
        panel.pending_new_session = false;
        panel.pending_session_order = None;
        panel.permissions = self.state.agent_permissions;
        panel.apply_saved_preferences(&self.state);

        let mut active_set = false;
        for tab in tabs {
            if tab.session_id.is_empty() || tab.session_id.starts_with("__pending__:") {
                continue;
            }
            let backend = backend_from_key(&tab.backend_key);
            bump_global_session_order(tab.order);
            let target = if backend == active_backend {
                &mut *panel
            } else {
                let entry = panel.parked_backends.entry(backend).or_insert_with(|| {
                    let mut p = Panel::new();
                    p.backend = backend;
                    p.owner_bot_id = bot_id.clone();
                    p.root = Some(worktree.clone());
                    p.workspace_root = Some(worktree.clone());
                    p.selected_worktree = Some(worktree.clone());
                    p.standalone = false;
                    p.shown = true;
                    p.auto_create_session = false;
                    p.permissions = self.state.agent_permissions;
                    p.apply_saved_preferences(&self.state);
                    Box::new(p)
                });
                &mut **entry
            };
            target.next_session_order = target.next_session_order.max(tab.order);
            let session = winc_agent::Session {
                id: tab.session_id.clone(),
                cwd: worktree.clone(),
                title: tab.title.clone(),
                model: None,
                effort: None,
                updated_at: None,
            };
            let mut conv = Conversation::new(session);
            conv.loaded = false;
            conv.system_prompt_sent = true;
            conv.bot_id = tab.bot_id;
            conv.order = tab.order;
            conv.permissions = target.permissions;
            conv.skip_permissions = target.antigravity_skip_permissions;
            let pref_key = format!("{}:{}", backend.key(), tab.session_id);
            if let Some(saved) = self.state.agent_session_preferences.get(&pref_key) {
                if let Some(permissions) = saved.permissions {
                    conv.permissions = permissions;
                }
                if let Some(skip_permissions) = saved.skip_permissions {
                    conv.skip_permissions = skip_permissions;
                }
                if !target.plan_only && saved.mode.is_some() {
                    conv.mode.clone_from(&saved.mode);
                }
                if saved.model.is_some() {
                    conv.model.clone_from(&saved.model);
                }
                if saved.effort.is_some() {
                    conv.effort.clone_from(&saved.effort);
                }
            }
            target.conversations.insert(tab.session_id.clone(), conv);
            if backend == active_backend && tab.session_id == active_tab.session_id {
                target.selected = Some(tab.session_id);
                active_set = true;
            } else if target.selected.is_none() {
                target.selected = Some(tab.session_id);
            }
        }
        if !active_set && panel.selected.is_none() {
            panel.selected = panel.conversations.keys().next().cloned();
        }
        panel.show_tab(Tab::Chat);
        panel.antigravity_skip_permissions = panel.current_skip_permissions();
        for parked in panel.parked_backends.values_mut() {
            parked.antigravity_skip_permissions = parked.current_skip_permissions();
        }

        if self.editor.workspace.as_ref().map(|w| w.root.as_path()) != Some(worktree.as_path()) {
            self.register_exclude(&worktree);
            let opened = match self.link.proxy {
                Some(_) => self.editor.open_folder_later(&worktree),
                None => self.editor.open_folder(&worktree),
            };
            if opened.is_ok() {
                self.reset_folder_views();
                self.watch_folder();
                self.panels.sidebar.visible = true;
            }
        }
        self.connect_agent();
        self.prewarm_parked_backends(&worktree);
        self.focus = Focus::Agent;
        self.reset_blink();
        self.request_redraw();
    }

    /// 首次恢复多客户端标签后，并行在后台为停放后端建立共享进程池连接，避免点击跨客户端标签时冷启动等待。
    fn prewarm_parked_backends(&mut self, worktree: &Path) {
        if self.shell.is_none() || self.link.proxy.is_none() {
            return;
        }
        let executable = self.config.agent_executable.as_deref().map(PathBuf::from);
        let Some(proxy) = self.link.proxy.clone() else {
            return;
        };
        let Some(panel) = &mut self.agent else {
            return;
        };
        for parked in panel.parked_backends.values_mut() {
            if parked.provider.is_some() || parked.conversations.is_empty() {
                continue;
            }
            if winc_backend::is_remote(worktree) {
                continue;
            }
            parked.root = Some(worktree.to_path_buf());
            parked.workspace_root = Some(worktree.to_path_buf());
            parked.selected_worktree = Some(worktree.to_path_buf());
            parked.standalone = false;
            parked.permissions = self.state.agent_permissions;
            parked.apply_saved_preferences(&self.state);
            let wake_proxy = proxy.clone();
            let wake = move || {
                let _ = wake_proxy.send_event(UserEvent::Agent(AgentEvent::Batch));
            };
            let shell = self.format.formatter.shell().clone();
            parked.waiting_for_proxy = false;
            let resolve_env = match agent_env_resolver(shell, false) {
                Ok(resolver) => resolver,
                Err(err) => {
                    parked.waiting_for_proxy = true;
                    parked.error = Some(err);
                    continue;
                }
            };
            let skip_permissions =
                parked.backend == Backend::Antigravity && parked.current_skip_permissions();
            parked.antigravity_skip_permissions = skip_permissions;
            if let Ok(provider) = parked.backend.connect_pooled_with_env(
                worktree.to_path_buf(),
                executable.clone(),
                resolve_env,
                skip_permissions,
                wake,
            ) {
                parked.provider = Some(provider);
                parked.provider_skip_permissions =
                    (parked.backend == Backend::Antigravity).then_some(skip_permissions);
                parked.connection = Connection::Connecting;
                parked.connecting_since = Some(Instant::now());
                parked.error = None;
            }
        }
    }

    fn swap_dispatch_antigravity_panel_for_session(&mut self, session_id: &str) -> bool {
        let has_session = self.agent.as_ref().is_some_and(|panel| {
            panel
                .dispatch_antigravity_panels
                .iter()
                .any(|p| p.conversations.contains_key(session_id))
        });
        if !has_session {
            return false;
        }
        self.persist_agent_preferences();
        let Some(panel) = self.agent.as_mut() else {
            return false;
        };
        let Some(idx) = panel
            .dispatch_antigravity_panels
            .iter()
            .position(|p| p.conversations.contains_key(session_id))
        else {
            return false;
        };
        let mut parked = std::mem::take(&mut panel.parked_backends);
        let mut dispatch_panels = std::mem::take(&mut panel.dispatch_antigravity_panels);
        let mut next = dispatch_panels.remove(idx);
        next.plan_only = panel.plan_only;
        next.rects = panel.rects;
        next.shown = panel.shown;
        next.width = panel.width;
        next.maximized = panel.maximized;
        next.owner_bot_id = panel.owner_bot_id.clone();
        next.bot_mentions = panel.bot_mentions.clone();
        next.workspace_root = panel.workspace_root.clone();
        next.git_repo = panel.git_repo.clone();
        next.selected_worktree = panel.selected_worktree.clone();
        next.worktrees = panel.worktrees.clone();
        next.worktree_creating = panel.worktree_creating;
        next.worktree_open = false;
        next.client_picker_open = false;
        next.auto_create_session = panel.auto_create_session;
        next.show_tab(Tab::Chat);
        panel.show_tab(Tab::Chat);
        let mut old = std::mem::replace(panel, next);
        old.clear_render_caches();
        old.limit_transcripts();
        if old.backend == Backend::Antigravity {
            dispatch_panels.push(old);
        } else {
            if let Some(parked_ag) = parked.remove(&Backend::Antigravity) {
                dispatch_panels.push(parked_ag);
            }
            parked.insert(old.backend, old);
        }
        panel.parked_backends = parked;
        panel.dispatch_antigravity_panels = dispatch_panels;
        true
    }

    /// 供反转控制外壳在指定工作树与归属作用域下切换到指定后端与会话。
    pub(in crate::app) fn open_shell_session(
        &mut self,
        worktree: PathBuf,
        bot_id: Option<String>,
        backend_key: &str,
        session_id: String,
    ) {
        let target_backend = backend_from_key(backend_key);
        let mut swapped_dispatch = false;
        if target_backend == Backend::Antigravity && !session_id.starts_with("__pending__:") {
            let same_scope = self.agent.as_ref().is_some_and(|p| {
                p.workspace_root.as_ref() == Some(&worktree) && p.owner_bot_id == bot_id
            });
            if !same_scope {
                self.mount_shell_agent_scoped(worktree.clone(), bot_id.clone(), None, None);
            }
            swapped_dispatch = self.swap_dispatch_antigravity_panel_for_session(&session_id);
        }
        if !swapped_dispatch {
            self.mount_shell_agent_scoped(worktree, bot_id, Some(backend_key), None);
        } else {
            self.focus = Focus::Agent;
            self.reset_blink();
        }
        if let Some(panel) = &mut self.agent {
            panel.pending_retry = None;
            panel.client_picker_open = false;
            panel.pending_new_session = false;
            panel.show_tab(Tab::Chat);
            if session_id.starts_with("__pending__:") {
                panel.selected = None;
            } else if panel.connection != Connection::Ready
                && panel.conversations.contains_key(&session_id)
            {
                panel.selected = Some(session_id);
            } else {
                panel.choose(session_id);
            }
        }
        self.sync_antigravity_permission_pool_for_selected();
        self.request_redraw();
    }

    /// 供反转控制外壳在指定工作树下使用指定客户端新建会话（允许与已有会话并行）。
    pub(in crate::app) fn new_shell_session(
        &mut self,
        worktree: PathBuf,
        backend_key: &str,
        system_prompt: Option<String>,
        bot_id: Option<String>,
    ) {
        if !self.agent_enabled() {
            return;
        }
        let backend = backend_from_key(backend_key);
        if !self.agent.as_ref().is_some_and(|p| {
            p.workspace_root.as_ref() == Some(&worktree) && p.owner_bot_id == bot_id
        }) {
            self.mount_shell_agent_scoped(worktree, bot_id.clone(), Some(backend_key), None);
        }
        self.start_new_session_with_backend(
            backend,
            system_prompt.filter(|s| !s.trim().is_empty()),
            bot_id,
        );
    }

    /// 供反转控制外壳在指定工作树下后台创建派工线程并自动发送 `brief`（不强行切换前台视图）。
    #[allow(clippy::too_many_arguments)]
    pub(in crate::app) fn dispatch_shell_session(
        &mut self,
        worktree: PathBuf,
        backend_key: &str,
        dispatch_id: String,
        title: String,
        brief: String,
        restore: Vec<crate::shell::ShellSavedTab>,
        model: Option<String>,
        effort: Option<String>,
        permissions: Option<String>,
    ) {
        if !self.agent_enabled() {
            return;
        }
        let backend = backend_from_key(backend_key);
        let is_current = self.agent.as_ref().is_some_and(|p| {
            p.workspace_root.as_ref() == Some(&worktree) && p.owner_bot_id.is_none()
        });
        let target_root_panel: &mut Panel = if is_current {
            self.agent.as_deref_mut().expect("checked is_current")
        } else {
            let entry = self
                .worktree_agents
                .entry(worktree.clone())
                .or_default();
            entry
                .primary
                .get_or_insert_with(|| {
                    let mut p = Panel::new();
                    p.backend = backend;
                    p.root = Some(worktree.clone());
                    p.workspace_root = Some(worktree.clone());
                    p.selected_worktree = Some(worktree.clone());
                    p.standalone = false;
                    p.shown = true;
                    p.auto_create_session = false;
                    Box::new(p)
                })
                .as_mut()
        };

        // 为停放工作树补齐历史标签占位（不覆盖已有会话）。
        if !is_current
            && target_root_panel.conversations.is_empty()
            && target_root_panel.parked_backends.is_empty()
            && target_root_panel.dispatch_antigravity_panels.is_empty()
        {
            for tab in restore {
                if tab.session_id.is_empty()
                    || tab.session_id.starts_with("__pending__:")
                    || tab.bot_id.is_some()
                {
                    continue;
                }
                let tab_backend = backend_from_key(&tab.backend_key);
                bump_global_session_order(tab.order);
                let slot: &mut Panel = if tab_backend == target_root_panel.backend {
                    target_root_panel
                } else {
                    target_root_panel
                        .parked_backends
                        .entry(tab_backend)
                        .or_insert_with(|| {
                            let mut p = Panel::new();
                            p.backend = tab_backend;
                            p.root = Some(worktree.clone());
                            p.workspace_root = Some(worktree.clone());
                            p.selected_worktree = Some(worktree.clone());
                            p.standalone = false;
                            p.shown = true;
                            p.auto_create_session = false;
                            Box::new(p)
                        })
                        .as_mut()
                };
                slot.next_session_order = slot.next_session_order.max(tab.order);
                let mut conv = Conversation::new(winc_agent::Session {
                    id: tab.session_id.clone(),
                    cwd: worktree.clone(),
                    title: tab.title,
                    model: None,
                    effort: None,
                    updated_at: None,
                });
                conv.loaded = false;
                conv.system_prompt_sent = true;
                conv.bot_id = tab.bot_id;
                conv.order = tab.order;
                slot.conversations.insert(tab.session_id, conv);
            }
        }

        let (dispatch_permissions, dispatch_skip_permissions) =
            match resolve_dispatch_permissions(backend, permissions.as_deref()) {
                Ok(resolved) => resolved,
                Err(_) => {
                    target_root_panel.record_failed_dispatch(
                        backend,
                        dispatch_id,
                        title,
                        "rejected",
                        Some(next_global_session_order()),
                    );
                    self.request_redraw();
                    return;
                }
            };
        let target_skip = backend == Backend::Antigravity && dispatch_skip_permissions;

        // 选择不干扰当前前台展示、手动会话及另一权限模式队列的目标槽位。
        let slot: &mut Panel = if backend == Backend::Antigravity {
            pick_antigravity_dispatch_slot(target_root_panel, &worktree, target_skip)
        } else if target_root_panel.backend == backend {
            target_root_panel
        } else {
            target_root_panel
                .parked_backends
                .entry(backend)
                .or_insert_with(|| {
                    let mut p = Panel::new();
                    p.backend = backend;
                    p.root = Some(worktree.clone());
                    p.workspace_root = Some(worktree.clone());
                    p.selected_worktree = Some(worktree.clone());
                    p.standalone = false;
                    p.shown = true;
                    p.auto_create_session = false;
                    Box::new(p)
                })
                .as_mut()
        };
        let dispatch_order = next_global_session_order();
        let needs_connect = slot.provider.is_none();
        if needs_connect {
            slot.root = Some(worktree.clone());
            slot.workspace_root = Some(worktree.clone());
            slot.selected_worktree = Some(worktree.clone());
            slot.standalone = false;
            slot.permissions = self.state.agent_permissions;
            slot.apply_saved_preferences(&self.state);
            slot.antigravity_skip_permissions = target_skip;
            let executable = self.config.agent_executable.as_deref().map(PathBuf::from);
            let shell = self.format.formatter.shell().clone();
            let skip_permissions = slot.backend == Backend::Antigravity && target_skip;
            let connect_result = if winc_backend::is_remote(&worktree) {
                Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "remote dispatch connection unavailable",
                ))
            } else if let Some(test_result) =
                try_test_dispatch_connect(slot.backend, &worktree, skip_permissions)
            {
                test_result
            } else if let Some(proxy) = self.link.proxy.clone() {
                match agent_env_resolver(shell, false) {
                    Ok(resolve_env) => {
                        let wake_proxy = proxy.clone();
                        let wake = move || {
                            let _ = wake_proxy.send_event(UserEvent::Agent(AgentEvent::Batch));
                        };
                        slot.backend.connect_pooled_with_env(
                            worktree,
                            executable,
                            resolve_env,
                            skip_permissions,
                            wake,
                        )
                    }
                    Err(err) => Err(std::io::Error::new(std::io::ErrorKind::NotConnected, err)),
                }
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::NotConnected,
                    "missing event loop proxy for dispatch connection",
                ))
            };
            match connect_result {
                Ok(provider) => {
                    slot.provider = Some(provider);
                    slot.provider_skip_permissions =
                        (slot.backend == Backend::Antigravity).then_some(skip_permissions);
                    slot.connection = Connection::Connecting;
                    slot.connecting_since = Some(Instant::now());
                    slot.error = None;
                }
                Err(err) => {
                    slot.provider = None;
                    slot.provider_skip_permissions = None;
                    slot.connection = Connection::Unavailable;
                    slot.connecting_since = None;
                    slot.error = Some(failure(slot.backend, Failure::Start));
                    let code = if err.kind() == std::io::ErrorKind::NotFound {
                        "executable_not_found"
                    } else {
                        "failed"
                    };
                    slot.record_failed_dispatch(
                        slot.backend,
                        dispatch_id,
                        title,
                        code,
                        Some(dispatch_order),
                    );
                    self.request_redraw();
                    return;
                }
            }
        } else if slot.backend == Backend::Antigravity
            && slot.provider_skip_permissions == Some(target_skip)
        {
            slot.antigravity_skip_permissions = target_skip;
        }
        slot.pending_session_order = Some(dispatch_order);
        slot.dispatch_queue.push_back(PendingDispatch {
            dispatch_id,
            title,
            brief,
            model,
            effort,
            permissions: Some(dispatch_permissions),
            skip_permissions: Some(dispatch_skip_permissions),
        });
        if !needs_connect && slot.connection == Connection::Ready && slot.opening.is_none() {
            slot.start_next_dispatch();
        }
        self.request_redraw();
    }

    /// 供反转控制外壳关闭指定工作树与归属作用域下的单个会话标签。
    pub(in crate::app) fn close_shell_session(
        &mut self,
        worktree: PathBuf,
        bot_id: Option<String>,
        backend_key: &str,
        session_id: &str,
    ) {
        let backend = backend_from_key(backend_key);
        let is_current = self.agent.as_ref().is_some_and(|p| {
            p.workspace_root.as_ref() == Some(&worktree) && p.owner_bot_id == bot_id
        });
        if is_current {
            let neighbor = self
                .agent
                .as_mut()
                .and_then(|panel| panel.remove_session_tab(backend, session_id));
            if let Some((next_backend, next_id)) = neighbor {
                let swapped = next_backend == Backend::Antigravity
                    && !next_id.starts_with("__pending__:")
                    && self.swap_dispatch_antigravity_panel_for_session(&next_id);
                if !swapped {
                    self.choose_agent_backend(next_backend);
                }
                if let Some(panel) = &mut self.agent {
                    panel.choose(next_id);
                }
                self.sync_antigravity_permission_pool_for_selected();
            }
            self.request_redraw();
            return;
        }
        let target_ctx = match bot_id {
            Some(id) => self.bot_agents.get_mut(&(worktree, id)),
            None => self.worktree_agents.get_mut(&worktree),
        };
        if let Some(ctx) = target_ctx
            && let Some(panel) = ctx.primary.as_mut()
        {
            let _ = panel.remove_session_tab(backend, session_id);
            self.request_redraw();
        }
    }

    /// 收集所有工作树（当前挂载与已停放）下原生 `winc-agent` 的会话摘要，供左侧导航栏只读展示。
    pub(in crate::app) fn collect_shell_agent_sessions(
        &self,
    ) -> Vec<crate::shell::ShellAgentSession> {
        let mut out = Vec::new();
        let push_panel = |panel: &Panel,
                          wt: &Path,
                          is_active_ws: bool,
                          out: &mut Vec<crate::shell::ShellAgentSession>| {
            for item in panel.session_tabs() {
                out.push(crate::shell::ShellAgentSession {
                    bot_id: item.bot_id,
                    dispatch_id: item.dispatch_id,
                    worktree: wt.to_path_buf(),
                    backend_key: item.backend.key(),
                    id: item.id,
                    title: item.title,
                    active: is_active_ws && item.active,
                    selected_in_worktree: item.active,
                    running: item.running,
                    waiting: item.waiting,
                    failed: item.failed,
                    error_code: item.error_code,
                    retry_at: item.retry_at,
                    completed_at: item.completed_at,
                    order: item.order,
                });
            }
        };
        if let Some(panel) = self.agent.as_deref()
            && let Some(wt) = panel.workspace_root.as_deref()
        {
            push_panel(panel, wt, true, &mut out);
        }
        for (wt, ctx) in &self.worktree_agents {
            if let Some(panel) = ctx.primary.as_deref() {
                push_panel(panel, wt, false, &mut out);
            }
        }
        for ((wt, _bot_id), ctx) in &self.bot_agents {
            if let Some(panel) = ctx.primary.as_deref() {
                push_panel(panel, wt, false, &mut out);
            }
        }
        out
    }

    /// 收集当前已挂载与停放后端上报的账号额度窗口，按后端去重供底部状态栏与浮窗展示。
    pub(in crate::app) fn collect_shell_agent_quotas(&self) -> Vec<crate::shell::ShellAgentQuota> {
        let now = unix_now();
        let mut by_backend: std::collections::BTreeMap<
            &'static str,
            crate::shell::ShellAgentQuota,
        > = std::collections::BTreeMap::new();
        let mut push_panel = |panel: &Panel| {
            let key = panel.backend.key();
            let has_limits = !panel.rate_limits.is_empty();
            let tier = panel.account_tier.clone();
            let windows: Vec<crate::shell::ShellAgentQuotaWindow> = panel
                .rate_limits
                .iter()
                .map(|w| crate::shell::ShellAgentQuotaWindow {
                    minutes: w.minutes,
                    remaining: w.remaining,
                    resets_at: w.resets_at,
                })
                .collect();
            by_backend
                .entry(key)
                .and_modify(|existing| {
                    if has_limits
                        && should_replace_quota_windows(&existing.windows, &windows, now)
                    {
                        existing.windows = windows.clone();
                    }
                    if existing.tier.is_none() && tier.is_some() {
                        existing.tier = tier.clone();
                    }
                })
                .or_insert(crate::shell::ShellAgentQuota {
                    backend_key: key,
                    tier,
                    windows,
                });
        };
        if let Some(panel) = self.agent.as_deref() {
            push_panel(panel);
            for parked in panel.parked_backends.values() {
                push_panel(parked);
            }
            for extra in &panel.dispatch_antigravity_panels {
                push_panel(extra);
            }
        }
        for ctx in self.worktree_agents.values().chain(self.bot_agents.values()) {
            if let Some(panel) = ctx.primary.as_deref() {
                push_panel(panel);
                for parked in panel.parked_backends.values() {
                    push_panel(parked);
                }
                for extra in &panel.dispatch_antigravity_panels {
                    push_panel(extra);
                }
            }
        }
        by_backend.into_values().collect()
    }

    fn start_new_session_with_backend(
        &mut self,
        backend: Backend,
        system_prompt: Option<String>,
        bot_id: Option<String>,
    ) {
        self.choose_agent_backend(backend);
        if let Some(panel) = &mut self.agent {
            if bot_id.is_some() && let Some(shell) = self.shell.as_ref() {
                panel.bot_mentions = shell.bot_mentions();
            }
            // 每个后端只有一个新建请求槽，不能用下一次点击覆盖在途会话的归属与提示词。
            if panel.opening.is_some_and(|opening| opening.is_new) || panel.pending_new_session {
                return;
            }
            panel.client_picker_open = false;
            panel.pending_retry = None;
            panel.selected = None;
            panel.pending_session_order = Some(next_global_session_order());
            panel.pending_bot_id = bot_id;
            panel.pending_system_prompt = system_prompt;
            panel.pending_new_session = true;
            panel.show_tab(Tab::Chat);
            if panel.connection == Connection::Ready && panel.opening.is_none() {
                panel.pending_new_session = false;
                panel.new_conversation(false);
            }
        }
        self.focus = Focus::Agent;
        self.request_redraw();
    }

    fn connect_agent(&mut self) {
        self.persist_agent_preferences();
        // ADE 模式下以 panel.workspace_root 为准，绝不误用尚未切换完的 self.editor.workspace。
        let workspace_root = if self.shell.is_some() {
            self.agent
                .as_ref()
                .and_then(|p| p.workspace_root.clone())
                .or_else(|| self.editor.workspace.as_ref().map(|w| w.root.clone()))
        } else {
            self.editor
                .workspace
                .as_ref()
                .map(|workspace| workspace.root.clone())
        };
        let standalone = workspace_root.is_none();
        let executable = self.config.agent_executable.as_deref().map(PathBuf::from);
        let known_git_root = self.git.root.clone();
        let known_worktrees = self.git.worktrees.clone();
        let mut refresh_repo = None;
        let Some(panel) = &mut self.agent else { return };
        let standalone_dir = match panel.backend {
            Backend::Codex => "codex-chat",
            Backend::Claude => "claude-chat",
            Backend::Antigravity => "antigravity-chat",
            Backend::OpenCode => "opencode-chat",
        };
        panel.permissions_open = false;
        panel.worktree_open = false;
        panel.provider = None;
        panel.provider_skip_permissions = None;
        panel.auto_resume_request = None;
        panel.follow_up_opening = None;
        panel.follow_up_failed = false;
        panel.accepts_images = panel.backend == Backend::Codex;
        panel.capabilities = winc_agent::Capabilities::default();
        panel.connection = Connection::Unavailable;
        panel.connecting_since = None;
        panel.last_stall = None;
        if let Some(ws_root) = &workspace_root {
            if winc_backend::is_remote(ws_root) {
                panel.root = None;
                panel.workspace_root = None;
                panel.git_repo = None;
                panel.selected_worktree = None;
                panel.worktrees.clear();
                panel.error = Some(t!("agent-remote", name = panel.backend.name()));
                return;
            }
            if panel.workspace_root.as_ref() != Some(ws_root) {
                panel.selected_worktree = None;
                panel.worktrees.clear();
                panel.worktree_creating = false;
            }
            let git_repo = winc_editor::git::find_root(ws_root);
            if panel.git_repo != git_repo {
                panel.worktrees.clear();
                if let Some(repo) = &git_repo
                    && known_git_root.as_ref() == Some(repo)
                    && !known_worktrees.is_empty()
                {
                    panel.worktrees = known_worktrees;
                }
            }
            panel.workspace_root = Some(ws_root.clone());
            panel.git_repo = git_repo.clone();
            refresh_repo = git_repo;
        } else {
            panel.workspace_root = None;
            panel.git_repo = None;
            panel.selected_worktree = None;
            panel.worktrees.clear();
            panel.worktree_creating = false;
        }
        let target_root = workspace_root
            .as_ref()
            .map(|ws_root| {
                panel
                    .selected_worktree
                    .clone()
                    .unwrap_or_else(|| ws_root.clone())
            })
            .or_else(|| winc_config::config_path().map(|path| path.with_file_name(standalone_dir)));
        let Some(root) = target_root else {
            panel.root = None;
            panel.error = Some(t!("agent-no-workspace", name = panel.backend.name()));
            return;
        };
        if panel.root.as_ref() != Some(&root) || panel.standalone != standalone {
            panel.catalog = Catalog::default();
            panel.conversations.clear();
            panel.clear_follow_up();
            panel.pending_retry = None;
            panel.selected = None;
            panel.attachments.clear();
            panel.images.clear();
            panel.history_ui = management::HistoryState::default();
            panel.default_model = None;
            panel.default_effort = None;
        }
        panel.apply_saved_preferences(&self.state);
        panel.standalone = standalone;
        panel.root = Some(root.clone());
        panel.waiting_for_proxy = false;
        panel.error = None;
        let shell = self.format.formatter.shell().clone();
        if let Some(proxy) = self.link.proxy.clone() {
            let wake = move || {
                let _ = proxy.send_event(UserEvent::Agent(AgentEvent::Batch));
            };
            let resolve_env = match agent_env_resolver(shell, winc_backend::is_remote(&root)) {
                Ok(resolver) => resolver,
                Err(err) => {
                    panel.provider_skip_permissions = None;
                    panel.waiting_for_proxy = true;
                    panel.error = Some(err);
                    return;
                }
            };
            let skip_permissions =
                panel.backend == Backend::Antigravity && panel.current_skip_permissions();
            panel.antigravity_skip_permissions = skip_permissions;
            let connection = if self.shell.is_some() && !standalone {
                panel
                    .backend
                    .connect_pooled_with_env(root, executable, resolve_env, skip_permissions, wake)
            } else {
                panel.backend.connect_with_env(
                    root,
                    standalone,
                    executable,
                    resolve_env,
                    skip_permissions,
                    wake,
                )
            };
            match connection {
                Ok(provider) => {
                    panel.provider = Some(provider);
                    panel.provider_skip_permissions =
                        (panel.backend == Backend::Antigravity).then_some(skip_permissions);
                    panel.connection = Connection::Connecting;
                    panel.connecting_since = Some(Instant::now());
                    panel.error = None;
                    for session in panel.conversations.values_mut() {
                        session.loaded = false;
                        session.older_request = None;
                    }
                    panel.catalog = Catalog::default();
                }
                Err(_) => {
                    panel.provider_skip_permissions = None;
                    panel.error = Some(failure(panel.backend, Failure::Start));
                }
            }
        }
        if refresh_repo.is_some() {
            self.refresh_agent_worktrees();
        }
    }

    pub(super) fn force_reconnect_agent(&mut self) {
        if let Some(panel) = &mut self.agent {
            panel.prepare_force_reconnect();
        }
        self.connect_agent();
        self.request_redraw();
    }

    /// 代理状态变更后刷新等待代理就绪的 Agent 面板提示，并在代理可用时自动重连。
    pub(super) fn on_proxy_status_changed(&mut self) {
        let has_waiting = self
            .agent
            .iter()
            .chain(&self.agent_split.peer)
            .any(|panel| {
                panel.waiting_for_proxy
                    || panel.parked_backends.values().any(|p| p.waiting_for_proxy)
            });
        if !has_waiting {
            self.request_redraw();
            return;
        }
        match winc_editor::proxy::policy_for(winc_editor::proxy::Scope::Agent) {
            winc_editor::proxy::ProxyPolicy::Unavailable(err) => {
                for panel in self.agent.iter_mut().chain(&mut self.agent_split.peer) {
                    if panel.waiting_for_proxy && panel.provider.is_none() {
                        panel.error = Some(err.clone());
                    }
                    for parked in panel.parked_backends.values_mut() {
                        if parked.waiting_for_proxy && parked.provider.is_none() {
                            parked.error = Some(err.clone());
                        }
                    }
                }
                self.request_redraw();
            }
            _ => {
                let reconnect_primary = self
                    .agent
                    .as_ref()
                    .is_some_and(|p| p.waiting_for_proxy && p.provider.is_none() && p.shown);
                let reconnect_peer = self
                    .agent_split
                    .peer
                    .as_ref()
                    .is_some_and(|p| p.waiting_for_proxy && p.provider.is_none() && p.shown);
                let prewarm_worktree = self.agent.as_ref().and_then(|panel| {
                    panel
                        .parked_backends
                        .values()
                        .any(|p| {
                            p.waiting_for_proxy
                                && p.provider.is_none()
                                && !p.conversations.is_empty()
                        })
                        .then(|| {
                            panel
                                .selected_worktree
                                .clone()
                                .or_else(|| panel.workspace_root.clone())
                                .or_else(|| panel.root.clone())
                        })
                        .flatten()
                });
                let retry_history_backends: Vec<Backend> = self
                    .agent
                    .as_ref()
                    .filter(|panel| panel.tab == Tab::History)
                    .map(|panel| {
                        panel
                            .parked_backends
                            .iter()
                            .filter(|(_, p)| {
                                p.waiting_for_proxy
                                    && p.provider.is_none()
                                    && p.conversations.is_empty()
                            })
                            .map(|(&backend, _)| backend)
                            .collect()
                    })
                    .unwrap_or_default();

                for panel in self.agent.iter_mut().chain(&mut self.agent_split.peer) {
                    if panel.waiting_for_proxy {
                        panel.waiting_for_proxy = false;
                        if panel.provider.is_some() || !panel.shown {
                            panel.error = None;
                        }
                    }
                    for parked in panel.parked_backends.values_mut() {
                        if parked.waiting_for_proxy {
                            parked.waiting_for_proxy = false;
                            if parked.provider.is_none() {
                                parked.history_probe_failed = false;
                                parked.error = None;
                            }
                        }
                    }
                }

                if reconnect_primary {
                    self.connect_agent();
                }
                if reconnect_peer {
                    self.with_agent_peer(Self::connect_agent);
                }
                if let Some(worktree) = prewarm_worktree {
                    self.prewarm_parked_backends(&worktree);
                }
                for backend in retry_history_backends {
                    self.fetch_all_agent_histories(Some(backend));
                }
                self.request_redraw();
            }
        }
    }

    /// 切换 Antigravity `skip_permissions` 进程池时仅重绑 `provider` 并重置当前目标会话的 `loaded`，
    /// 保留 `catalog` 以及其他标签页的 `loaded`、`transcript`、`draft`、`queue` 与 `pending_restore` 状态。
    ///
    /// 说明：受限于当前单 `Panel` 单 `provider` 架构，新连接仍会绑定到目标池键
    /// `(Backend::Antigravity, skip_permissions, executable)`，但不会粗暴清空无关会话状态。
    pub(super) fn toggle_antigravity_skip_permissions(&mut self) {
        let Some(panel) = &mut self.agent else {
            return;
        };
        if panel.backend != Backend::Antigravity {
            return;
        }
        let skip_permissions = !panel.current_skip_permissions();
        if let Some(session) = panel.selected.clone()
            && let Some(conv) = panel.conversations.get_mut(&session)
        {
            conv.skip_permissions = skip_permissions;
            panel.update_session_preferences(&session, |prefs| {
                prefs.skip_permissions = Some(skip_permissions);
            });
        }
        self.persist_agent_preferences();
        self.rebind_antigravity_pool(skip_permissions);
    }

    fn pending_antigravity_pool_rebind(&self) -> Option<bool> {
        let panel = self.agent.as_ref()?;
        if panel.backend != Backend::Antigravity || panel.provider.is_none() {
            return None;
        }
        let target_skip = panel.current_skip_permissions();
        (target_skip != panel.antigravity_skip_permissions).then_some(target_skip)
    }

    fn sync_antigravity_permission_pool_for_selected(&mut self) {
        let Some(target_skip) = self.pending_antigravity_pool_rebind() else {
            return;
        };
        self.rebind_antigravity_pool(target_skip);
    }

    fn rebind_antigravity_pool(&mut self, skip_permissions: bool) {
        let executable = self.config.agent_executable.as_deref().map(PathBuf::from);
        let shell = self.format.formatter.shell().clone();
        let Some(proxy) = self.link.proxy.clone() else {
            return;
        };
        let Some((root, standalone)) = self.agent.as_mut().and_then(|panel| {
            if panel.backend != Backend::Antigravity {
                return None;
            }
            panel.antigravity_skip_permissions = skip_permissions;
            Some((panel.root.clone(), panel.standalone))
        }) else {
            return;
        };
        let Some(root) = root else {
            self.connect_agent();
            return;
        };
        let Some(panel) = &mut self.agent else {
            return;
        };
        panel.prepare_permission_pool_switch();
        panel.waiting_for_proxy = false;
        let wake = move || {
            let _ = proxy.send_event(UserEvent::Agent(AgentEvent::Batch));
        };
        let resolve_env = match agent_env_resolver(shell, winc_backend::is_remote(&root)) {
            Ok(resolver) => resolver,
            Err(err) => {
                panel.provider = None;
                panel.provider_skip_permissions = None;
                panel.connection = Connection::Unavailable;
                panel.connecting_since = None;
                panel.waiting_for_proxy = true;
                panel.error = Some(err);
                return;
            }
        };
        let connection = if self.shell.is_some() && !standalone {
            panel
                .backend
                .connect_pooled_with_env(root, executable, resolve_env, skip_permissions, wake)
        } else {
            panel.backend.connect_with_env(
                root,
                standalone,
                executable,
                resolve_env,
                skip_permissions,
                wake,
            )
        };
        match connection {
            Ok(provider) => {
                panel.provider_skip_permissions = Some(skip_permissions);
                panel.finish_permission_pool_switch(provider);
            }
            Err(_) => {
                panel.provider = None;
                panel.provider_skip_permissions = None;
                panel.connection = Connection::Unavailable;
                panel.connecting_since = None;
                panel.error = Some(failure(panel.backend, Failure::Start));
            }
        }
    }

    pub(super) fn agent_timer_tick(&mut self, now: Instant) -> Option<Instant> {
        let parked_wake = self.release_expired_parked_providers(now);
        let pet_wake = self.agent_pet_timer(now);
        let active_wake = self.agent_pane_timer_tick(now);
        let peer_wake = self
            .with_agent_peer(|app| app.agent_pane_timer_tick(now))
            .flatten();
        active_wake
            .into_iter()
            .chain(peer_wake)
            .chain(parked_wake)
            .chain(pet_wake)
            .min()
    }

    fn release_expired_parked_providers(&mut self, now: Instant) -> Option<Instant> {
        let grace = self.parked_provider_grace();
        for context in self
            .worktree_agents
            .values_mut()
            .chain(self.bot_agents.values_mut())
        {
            context.release_expired_idle_provider_with_grace(now, grace);
        }
        self.worktree_agents
            .values()
            .chain(self.bot_agents.values())
            .filter_map(|ctx| ctx.next_provider_release_with_grace(grace))
            .min()
    }

    fn agent_pane_timer_tick(&mut self, now: Instant) -> Option<Instant> {
        let animations_on = self.animations_on();
        let (scrollbar_wake, scrollbar_redraw) = {
            let panel = self.agent.as_mut()?;
            if panel.shown {
                panel.tick_scrollbars(now, animations_on)
            } else {
                panel.hide_all_scrollbars();
                (None, false)
            }
        };
        if scrollbar_redraw {
            self.request_redraw();
        }
        let stall_timeout = self.config.agent_stall_timeout();
        let panel = self.agent.as_mut()?;
        let current_stall = panel.stall_state(now, stall_timeout);
        let stall_changed = current_stall != panel.last_stall;
        panel.last_stall = current_stall;
        let stall_wake = panel.next_stall_wake(now, stall_timeout);
        let quota_wake =
            if panel.connection == Connection::Ready && panel.backend == Backend::Codex {
            let due = panel.rate_limits_refresh.unwrap_or(now);
            if now >= due {
                if panel.rate_limits_request.is_none() {
                    panel.rate_limits_request = panel.submit(Command::RateLimits);
                }
                panel.rate_limits_refresh = Some(now + Duration::from_secs(60));
            }
            panel.rate_limits_refresh
        } else {
            None
        };
        let process_animating = panel.tab == Tab::Chat
            && panel.approval().is_none()
            && panel.current().is_some_and(|session| {
                session.transcript.process_animating || session.transcript.reading_animating
            });
        let base_wake = quota_wake
            .into_iter()
            .chain(scrollbar_wake)
            .chain(stall_wake)
            .min();
        let shown = panel.shown;
        let busy_or_animating = panel.busy() || process_animating || panel.worktree_creating;
        if !shown || !busy_or_animating {
            panel.timer_wake = None;
            if stall_changed && shown {
                self.request_redraw();
            }
            return base_wake;
        }
        if let Some(wake) = panel.timer_wake
            && now < wake
        {
            if stall_changed {
                self.request_redraw();
            }
            return Some(base_wake.map_or(wake, |base| base.min(wake)));
        }
        let next = now + Duration::from_millis(if process_animating { 16 } else { 33 });
        let redraw = panel.timer_wake.is_some() || stall_changed;
        panel.timer_wake = Some(next);
        if redraw {
            self.request_redraw();
        }
        Some(base_wake.map_or(next, |base| base.min(next)))
    }

    pub(super) fn advance_agent_stream(&mut self, now: Instant) {
        let smooth = self.animations_on();
        let advance = |panel: &mut Panel| {
            if !panel.shown || panel.tab != Tab::Chat || !smooth {
                panel.flush_all_streams();
                panel.poll_follow_up();
                return;
            }
            let selected = panel.selected.as_deref().map(str::to_owned);
            let mut ready_to_dequeue = Vec::new();
            for (id, session) in &mut panel.conversations {
                let had_pending = session.transcript.has_stream_pending();
                if selected.as_deref() == Some(id.as_str()) {
                    session.advance_stream(now);
                } else {
                    session.flush_stream();
                }
                if panel.follow_up.as_ref() != Some(id)
                    && had_pending
                    && !session.transcript.has_stream_pending()
                    && !session.queue.is_empty()
                    && session.editing.is_none()
                    && session.running.is_none()
                    && session.status == Some(TurnStatus::Completed)
                {
                    ready_to_dequeue.push(id.clone());
                }
            }
            for id in ready_to_dequeue {
                panel.send_queued(&id, 0, false);
            }
            panel.poll_follow_up();
        };
        for panel in self.agent.iter_mut().chain(&mut self.agent_split.peer) {
            advance(panel);
        }
    }

    pub(super) fn agent_animating(&self) -> bool {
        if !self.animations_on() {
            return false;
        }
        let now = Instant::now();
        let active = |panel: &Panel| {
            panel.shown
                && (panel.copied.is_some()
                    || panel.scrollbar_animating(now)
                    || (panel.tab == Tab::History && panel.history_loading())
                    || (panel.tab == Tab::Chat
                        && panel.approval().is_none()
                        && panel.elicitation().is_none()
                        && panel.current().is_some_and(|session| {
                            session.transcript.has_stream_pending()
                                || session.transcript.fade_animating(now)
                                || session.transcript.follow_animating
                                || session.transcript.process_animating
                                || session.transcript.reading_animating
                        })))
        };
        self.agent.as_deref().is_some_and(active)
            || self.agent_split.peer.as_deref().is_some_and(active)
    }

    pub(super) fn poll_agent(&mut self) {
        let focused = self.window.focused && self.focus == Focus::Agent && !self.settings.open;
        self.poll_agent_pane(focused);
        self.with_agent_peer(|app| app.poll_agent_pane(false));
    }

    fn poll_agent_pane(&mut self, focused: bool) {
        let pending_images: Vec<String> = self
            .agent
            .as_mut()
            .map(|panel| panel.pending_markdown_images.drain(..).collect())
            .unwrap_or_default();
        for url in pending_images {
            self.request_agent_markdown_image(&url);
        }
        if self
            .agent
            .as_ref()
            .is_none_or(|panel| panel.provider.is_none())
        {
            self.restore_agent_usage();
            return;
        }
        let in_shell = self.shell.is_some();
        let animations_on = self.animations_on();
        let mut title_updated = false;
        let Some(panel) = &mut self.agent else { return };
        let pending_title_jobs: Vec<_> = panel.pending_title_jobs.drain(..).collect();
        let title_results: Vec<_> = panel.title_results_rx.try_iter().collect();
        let title_tx = panel.title_results_tx.clone();
        for res in title_results {
            title_updated |= panel.apply_title_job_result(res);
        }
        for (thread_id, expected_rev, settings_rev, prompt) in pending_title_jobs {
            if super::agent::title::spawn_title_job(
                &self.config,
                thread_id.clone(),
                expected_rev,
                settings_rev,
                false,
                prompt,
                title_tx.clone(),
            )
            .is_none()
            {
                panel.title_tasks.finish(&thread_id, expected_rev, settings_rev);
            }
        }
        let Some(events) = panel.provider.as_mut().map(|provider| provider.drain()) else {
            if title_updated {
                self.request_redraw();
            }
            return;
        };
        let smooth = animations_on
            && panel.shown
            && panel.tab == Tab::Chat
            && panel.approval().is_none()
            && panel.elicitation().is_none();
        let mut hidden_approval = None;
        let mut touched = Vec::new();
        let mut notices = Vec::new();
        let mut checkpoints = Vec::new();
        let mut ended = Vec::new();
        for event in events {
            if let Event::TurnEnded(turn, _) = &event
                && panel.follow_up.as_ref() != Some(&turn.session)
            {
                ended.push(turn.session.clone());
            }
            notices.extend(panel.completion_notice(&event, focused));
            notices.extend(panel.attention_notice(&event, focused));
            if !panel.shown && matches!(event, Event::Approval(_) | Event::Elicitation(_)) {
                hidden_approval = Some(panel.backend.name());
            }
            if let Event::TurnStarted(_, turn) = &event
                && !panel.standalone
                && panel.follow_up.as_ref() != Some(&turn.session)
                && let Some(root) = panel.root.as_ref()
                && !winc_backend::is_remote(root)
                && panel
                    .conversations
                    .get(&turn.session)
                    .is_some_and(|session| !session.turn_checkpoints.contains_key(turn))
            {
                checkpoints.push((root.clone(), turn.clone()));
            }
            if let Event::Item(_, item, true) = &event
                && item.kind == ItemKind::FileChange
            {
                touched.extend(editor::reported_files(panel.root.as_deref(), &item.files));
            }
            panel.ingest_event(event, smooth);
        }
        panel.poll_follow_up();
        let queued_sessions: Vec<_> = panel
            .conversations
            .iter()
            .filter(|(id, session)| {
                panel.follow_up.as_ref() != Some(*id)
                    && !session.queue.is_empty()
                    && session.editing.is_none()
                    && session.running.is_none()
                    && !session.transcript.has_stream_pending()
                    && session.status == Some(TurnStatus::Completed)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in queued_sessions {
            panel.send_queued(&id, 0, false);
        }
        panel.limit_transcripts();
        // 同步排空停放后端事件：既支持 ADE 多客户端并行流式输出，也支持后台静默拉取跨客户端历史会话。
        let mut parked_redraw = false;
        if in_shell
            || !panel.parked_backends.is_empty()
            || !panel.dispatch_antigravity_panels.is_empty()
        {
            for parked in panel
                .parked_backends
                .values_mut()
                .chain(panel.dispatch_antigravity_panels.iter_mut())
            {
                let Some(provider) = parked.provider.as_mut() else {
                    continue;
                };
                for event in provider.drain() {
                    parked.ingest_event(event, false);
                    parked_redraw = true;
                }
                parked.limit_transcripts();
            }
        }
        let shown = panel.shown;
        if !shown
            && !panel.any_active()
            && panel.follow_up.is_none()
            && panel.backend == Backend::Codex
        {
            panel.provider = None;
            panel.provider_skip_permissions = None;
        }
        self.persist_agent_preferences();
        for session in ended {
            self.remember_agent_usage(&session);
        }
        self.restore_agent_usage();
        if !touched.is_empty() {
            self.sync_documents(|path| touched.iter().any(|changed| changed == path));
        }
        for (root, turn) in checkpoints {
            self.capture_agent_checkpoint(root, turn);
        }
        if shown || parked_redraw {
            self.request_redraw();
        } else if let Some(name) = hidden_approval {
            self.flash(t!("agent-hidden-approval", name = name));
        }
        if !notices.is_empty() {
            self.publish_agent_notifications(notices);
        }
    }

    /// 记下一个会话这一轮结束时的 token 用量和费用，供重新打开会话时恢复状态栏。
    ///
    /// ACP 后端（如 OpenCode）在恢复历史会话时不会重发 `usage_update`，只能由 Winc 自己记住。
    fn remember_agent_usage(&mut self, session: &str) {
        let Some(panel) = &self.agent else {
            return;
        };
        let key = agent_usage_key(panel.backend, session);
        let Some(conversation) = panel.conversations.get(session) else {
            return;
        };
        let report = winc_config::AgentUsage {
            total: conversation.tokens.0,
            last: conversation.tokens.1,
            window: conversation.tokens.2,
            cost: conversation.cost.clone(),
            updated: 0,
        };
        if report.is_empty()
            || self
                .state
                .agent_usage
                .get(&key)
                .is_some_and(|known| known.same_report(&report))
        {
            return;
        }
        let usage = winc_config::AgentUsage {
            updated: unix_now(),
            ..report
        };
        self.update_state(move |state| state.remember_agent_usage(key, usage));
    }

    /// 当前会话还没有 token 数据时，用上次记下的数值恢复状态栏。
    ///
    /// 只在会话没有任何用量时填入，避免覆盖这一轮刚刚收到的新数值。
    fn restore_agent_usage(&mut self) {
        let Some(panel) = &self.agent else {
            return;
        };
        let Some(session) = panel.selected.clone() else {
            return;
        };
        let key = agent_usage_key(panel.backend, &session);
        let Some(usage) = self.state.agent_usage.get(&key).cloned() else {
            return;
        };
        let Some(panel) = &mut self.agent else {
            return;
        };
        let Some(conversation) = panel.conversations.get_mut(&session) else {
            return;
        };
        if conversation.tokens == (0, 0, None) && conversation.cost.is_none() {
            conversation.tokens = (usage.total, usage.last, usage.window);
            conversation.cost = usage.cost;
        }
    }

    pub(super) fn paste_agent_image(&mut self) -> bool {
        let Some(panel) = &mut self.agent else {
            return false;
        };
        if panel.history_field_focused() || panel.elicitation_field_focused() {
            return false;
        }
        let Some(png) = self.clipboard.png() else {
            return false;
        };
        panel.push_image_bytes(png);
        true
    }

    pub(super) fn agent_send(&mut self) {
        if !self.ime.field_preedit.is_empty() || !self.agent_project_matches() {
            return;
        }
        if self
            .agent
            .as_mut()
            .is_some_and(|panel| panel.confirm_workspace_prompt())
        {
            self.persist_agent_preferences();
            self.request_redraw();
            return;
        }
        if self
            .agent
            .as_ref()
            .is_some_and(|panel| !panel.in_follow_up())
            && self.try_dispatch_agent_slash()
        {
            self.request_redraw();
            return;
        }
        let prompt_opened;
        if let Some(panel) = &mut self.agent {
            if panel.can_stop() || panel.editing_queue() {
                panel.enqueue();
            } else {
                panel.send();
            }
            prompt_opened = panel.workspace_prompt_open();
            self.persist_agent_preferences();
            self.request_redraw();
        } else {
            prompt_opened = false;
        }
        if prompt_opened {
            self.refresh_agent_worktrees();
        }
    }

    fn agent_confirm_reply(&mut self, reply: &str) {
        if !self.ime.field_preedit.is_empty() || !self.agent_project_matches() {
            return;
        }
        let Some(key) = self.agent.as_ref().and_then(|panel| {
            if panel.permissions_open
                || panel.client_picker_open
                || panel.usage_popover_open
                || panel.worktree_open
                || panel.workspace_prompt_open()
                || panel.history_field_focused()
                || panel.elicitation_field_focused()
                || panel.can_stop()
                || panel.editing_queue()
                || !panel.field.text().is_empty()
                || !panel.attachments.is_empty()
                || !panel.images.is_empty()
            {
                return None;
            }
            panel.active_ade_confirm()
        }) else {
            return;
        };
        if let Some(panel) = &mut self.agent {
            panel.field.set_text(reply);
            panel.completion = composer::Completion::default();
        }
        self.agent_send();
        if let Some(panel) = &mut self.agent {
            let sent = panel.conversations.get(&key.session).is_some_and(|session| {
                session.send_request.is_some() || session.auto_compaction.is_some()
            });
            if sent {
                panel.dismiss_ade_confirm(&key);
            }
            if (sent || !panel.workspace_prompt_open()) && panel.field.text() == reply {
                panel.field.set_text("");
            }
        }
        self.request_redraw();
    }

    fn try_dispatch_agent_slash(&mut self) -> bool {
        let Some(panel) = self.agent.as_ref() else {
            return false;
        };
        if panel.editing_queue() || !panel.attachments.is_empty() || !panel.images.is_empty() {
            return false;
        }
        let trimmed = panel.field.text().trim();
        if !trimmed.starts_with('/') {
            return false;
        }
        let (head, rest) = match trimmed.split_once(char::is_whitespace) {
            Some((head, rest)) => (head, rest.trim()),
            None => (trimmed, ""),
        };
        let command = head.to_ascii_lowercase();
        let ready = panel.connection == Connection::Ready;
        match command.as_str() {
            "/new" if rest.is_empty() && ready && panel.opening.is_none() => {
                let panel = self.agent.as_mut().expect("active agent");
                panel.field.set_text("");
                panel.completion = composer::Completion::default();
                panel.new_conversation(false);
                true
            }
            "/resume" if rest.is_empty() && ready => {
                let panel = self.agent.as_mut().expect("active agent");
                panel.field.set_text("");
                panel.completion = composer::Completion::default();
                self.open_agent_history();
                true
            }
            "/diff" if rest.is_empty() && panel.current().is_some() => {
                let panel = self.agent.as_mut().expect("active agent");
                panel.field.set_text("");
                panel.completion = composer::Completion::default();
                panel.show_tab(Tab::Changes);
                true
            }
            "/model" if rest.is_empty() && !panel.models().is_empty() => {
                let panel = self.agent.as_mut().expect("active agent");
                panel.field.set_text("");
                panel.completion = composer::Completion::default();
                panel.show_tab(Tab::Models);
                true
            }
            "/compact" if rest.is_empty() && panel.can_compact() => {
                let panel = self.agent.as_mut().expect("active agent");
                panel.field.set_text("");
                panel.completion = composer::Completion::default();
                if panel.compact_session() {
                    self.flash(t!("agent-compact-started"));
                }
                true
            }
            "/fork" if rest.is_empty() && panel.can_fork() && panel.selected.is_some() => {
                let panel = self.agent.as_mut().expect("active agent");
                panel.field.set_text("");
                panel.completion = composer::Completion::default();
                panel.fork_current_session();
                true
            }
            "/plan" if panel.plan_only && rest.is_empty() => {
                let panel = self.agent.as_mut().expect("active agent");
                panel.field.set_text("");
                panel.completion = composer::Completion::default();
                true
            }
            "/plan" if panel.has_plan_control() => {
                if rest.is_empty() {
                    let panel = self.agent.as_mut().expect("active agent");
                    panel.field.set_text("");
                    panel.completion = composer::Completion::default();
                    if panel.toggle_plan_mode() {
                        let label = if panel.plan_mode() {
                            t!("agent-plan-mode-on")
                        } else {
                            t!("agent-plan-mode-off")
                        };
                        self.flash(label);
                    }
                    true
                } else {
                    let rest = rest.to_owned();
                    let panel = self.agent.as_mut().expect("active agent");
                    panel.set_plan_mode(true);
                    panel.field.set_text(&rest);
                    panel.field.set_caret(rest.len(), false);
                    panel.completion = composer::Completion::default();
                    false
                }
            }
            "/review" if panel.can_review() => {
                let branches = self.agent_review_branches(panel);
                let target = if rest.is_empty() {
                    winc_agent::ReviewTarget::UncommittedChanges
                } else if let Some(branch) = rest
                    .strip_prefix("base ")
                    .or_else(|| rest.strip_prefix("--base "))
                    .map(str::trim)
                    .filter(|b| !b.is_empty())
                {
                    winc_agent::ReviewTarget::BaseBranch(branch.to_owned())
                } else if branches.iter().any(|branch| branch == rest) {
                    winc_agent::ReviewTarget::BaseBranch(rest.to_owned())
                } else {
                    winc_agent::ReviewTarget::Custom(rest.to_owned())
                };
                let panel = self.agent.as_mut().expect("active agent");
                panel.field.set_text("");
                panel.completion = composer::Completion::default();
                panel.start_review(target);
                true
            }
            _ => false,
        }
    }

    fn agent_project_matches(&mut self) -> bool {
        let matches = self
            .agent
            .as_ref()
            .is_some_and(|panel| self.agent_matches_workspace(panel));
        if !matches {
            let name = self
                .agent
                .as_ref()
                .map_or(t!("agent-title"), |panel| panel.backend.name());
            self.flash(t!("agent-project-changed", name = name));
        }
        matches
    }

    pub(crate) fn agent_matches_workspace(&self, panel: &Panel) -> bool {
        if self.shell.is_some() {
            return !panel.standalone && panel.workspace_root.is_some();
        }
        match &self.editor.workspace {
            None => panel.standalone,
            Some(workspace) => {
                !panel.standalone
                    && panel.workspace_root.as_ref().or(panel.root.as_ref())
                        == Some(&workspace.root)
            }
        }
    }

    pub(crate) fn agent_rects(&self) -> PanelRects {
        self.agent
            .as_ref()
            .filter(|panel| panel.shown)
            .map_or(PanelRects::default(), |panel| panel.rects)
    }

    pub(super) fn agent_caption_controls(&self) -> impl Iterator<Item = Rect> + '_ {
        self.agent
            .iter()
            .filter(|panel| panel.shown && panel.rects.body.w > 0.0)
            .flat_map(|panel| {
                std::iter::once(panel.rects.divider).chain(panel.hits.iter().map(|(rect, _)| *rect))
            })
            .filter(|rect| rect.y < TOP_BAR_END)
    }

    pub(super) fn layout_agent(&mut self) {
        let available_width = self.agent_available_width();
        let git_full = self.git.panel.full && self.git_panel_shown();
        let Some(panel) = self.agent.as_mut().filter(|panel| panel.shown) else {
            return;
        };
        panel.rects = PanelRects::default();
        if git_full || !self.config.agent_enabled.unwrap_or(true) {
            return;
        }
        let layout = &mut self.layout;
        if panel.maximized || self.agent_split.open {
            panel.rects.body = Rect::new(
                layout.editor.x,
                layout.top_bar.y,
                layout.editor.w,
                layout.editor.bottom() - layout.top_bar.y,
            );
            return;
        }
        let right = layout.editor.right();
        let max_width = (available_width * 0.8).floor();
        let preferred_width = if panel.width.is_finite() {
            panel.width
        } else {
            available_width * 0.5
        };
        let w = preferred_width.min(max_width).round();
        let left = right - w;
        let end = left - ISLAND_GAP;
        let top = layout.top_bar.y;
        let height = layout.editor.bottom() - top;
        panel.rects.body = Rect::new(left, top, w, height);
        let divider_top = layout.top_bar.y;
        panel.rects.divider = Rect::new(
            end,
            divider_top,
            ISLAND_GAP,
            layout.editor.bottom() - divider_top,
        );
        layout.editor.w = (end - layout.editor.x).max(0.0);
        layout.top_bar.w = (end - layout.top_bar.x).max(0.0);
        layout.tabs.w = layout.tabs.w.min((end - 8.0 - layout.tabs.x).max(0.0));
        layout.text.w = (end - layout.text.x).max(0.0);
        layout.search.w = layout.search.w.min((layout.editor.w - 48.0).max(0.0));
        if layout.search.h > 0.0 {
            layout.search.x = (end - layout.search.w - 18.0).max(layout.editor.x);
        }
        layout.picker.w = layout.picker.w.min((layout.editor.w - 48.0).max(0.0));
        if layout.picker.h > 0.0 {
            layout.picker.x = (layout.editor.x + (layout.editor.w - layout.picker.w) * 0.5).round();
        }
    }

    /// 复制成功后让 Agent 面板上的按钮短暂显示 ✓。
    fn note_agent_copied(&mut self, target: CopiedTarget) {
        if let Some(panel) = self.agent.as_mut() {
            panel.note_copied(target);
        }
    }

    pub(in crate::app) fn agent_click(&mut self, x: f32, y: f32) -> bool {
        let rects = self.agent_rects();
        if rects.divider.contains(x, y) {
            self.pointer.drag = Drag::AgentDivider(x - rects.body.x);
            return true;
        }
        if !rects.body.contains(x, y)
            || self.window_control_at(x, y).is_some()
            || self.resize_edge_at(x, y).is_some()
        {
            if let Some(panel) = &mut self.agent {
                let prompt_closed = panel.cancel_workspace_prompt();
                let overlay_closed = std::mem::take(&mut panel.permissions_open)
                    || std::mem::take(&mut panel.worktree_open)
                    || std::mem::take(&mut panel.client_picker_open)
                    || std::mem::take(&mut panel.usage_popover_open);
                if prompt_closed || overlay_closed {
                    self.request_redraw();
                }
            }
            return false;
        }
        if !self.agent.as_ref().is_some_and(|panel| panel.worktree_open) {
            self.focus_agent_pane_at(x, y);
        }
        let Some(panel) = &mut self.agent else {
            return false;
        };
        if panel.workspace_prompt_open() {
            let hit = panel.hits.iter().find_map(|(rect, hit)| {
                if !rect.contains(x, y) {
                    return None;
                }
                match hit {
                    Hit::SelectWorktree(target) => Some(Hit::SelectWorktree(target.clone())),
                    Hit::CreateWorktree => Some(Hit::CreateWorktree),
                    Hit::WorkspacePromptConfirm => Some(Hit::WorkspacePromptConfirm),
                    Hit::WorkspacePromptCancel => Some(Hit::WorkspacePromptCancel),
                    _ => None,
                }
            });
            match hit {
                Some(Hit::SelectWorktree(target)) => self.choose_agent_worktree(target),
                Some(Hit::CreateWorktree) => self.create_agent_worktree(),
                Some(Hit::WorkspacePromptConfirm) => {
                    if panel.confirm_workspace_prompt() {
                        self.persist_agent_preferences();
                    }
                }
                Some(Hit::WorkspacePromptCancel) | None => {
                    panel.cancel_workspace_prompt();
                }
                _ => {}
            }
            self.request_redraw();
            return true;
        }
        if panel.permissions_open {
            panel.permissions_open = false;
            if let Some(hit) = panel.hits.iter().find_map(|(rect, hit)| match hit {
                Hit::SetPermissions(mode) if rect.contains(x, y) => {
                    Some(Hit::SetPermissions(*mode))
                }
                Hit::ToggleAntigravitySkipPermissions if rect.contains(x, y) => {
                    Some(Hit::ToggleAntigravitySkipPermissions)
                }
                Hit::SetMode(mode) if rect.contains(x, y) => Some(Hit::SetMode(mode.clone())),
                _ => None,
            }) {
                match hit {
                    Hit::SetPermissions(mode) => {
                        panel.choose_permissions(mode);
                        self.update_state(move |state| state.agent_permissions = mode);
                        self.persist_agent_preferences();
                    }
                    Hit::ToggleAntigravitySkipPermissions => {
                        self.toggle_antigravity_skip_permissions();
                    }
                    Hit::SetMode(mode) => {
                        panel.choose_mode(mode);
                        self.persist_agent_preferences();
                    }
                    _ => {}
                }
            }
            self.request_redraw();
            return true;
        }
        if panel.usage_popover_open {
            let inside = panel.usage_popover_rect.contains(x, y)
                || panel.hits.iter().any(|(rect, hit)| {
                    matches!(hit, Hit::Compact | Hit::ToggleUsagePopover) && rect.contains(x, y)
                });
            if !inside {
                panel.usage_popover_open = false;
            }
        }
        if panel.client_picker_open {
            panel.client_picker_open = false;
            if let Some(backend) = panel.hits.iter().find_map(|(rect, hit)| {
                if let Hit::NewSessionWithBackend(backend) = hit
                    && rect.contains(x, y)
                {
                    Some(*backend)
                } else {
                    None
                }
            }) {
                let owner_bot_id = panel.owner_bot_id.clone();
                if let Some(bot_id) = owner_bot_id
                    && self.shell.is_some()
                {
                    self.with_shell(|shell, ctx| {
                        shell.on_new_bot_session(ctx, bot_id, backend.key().to_owned());
                    });
                } else {
                    self.start_new_session_with_backend(backend, None, None);
                }
                return true;
            }
            self.request_redraw();
            return true;
        }
        if panel.worktree_open {
            panel.worktree_open = false;
            if let Some(hit) = panel.hits.iter().find_map(|(rect, hit)| match hit {
                Hit::SelectWorktree(target) if rect.contains(x, y) => {
                    Some(Hit::SelectWorktree(target.clone()))
                }
                Hit::CreateWorktree if rect.contains(x, y) => Some(Hit::CreateWorktree),
                _ => None,
            }) {
                match hit {
                    Hit::SelectWorktree(target) => self.choose_agent_worktree(target),
                    Hit::CreateWorktree => self.create_agent_worktree(),
                    _ => {}
                }
            }
            self.request_redraw();
            return true;
        }
        if self.config.agent_show_pet.unwrap_or(true)
            && self.agent_pet.rect.contains(x, y)
            && !panel
                .hits
                .iter()
                .any(|(rect, hit)| matches!(hit, Hit::Complete(_)) && rect.contains(x, y))
        {
            self.press_agent_pet(x, y);
            return true;
        }
        if panel.field.view.area.contains(x, y) {
            panel.clear_history_focus();
            if let Some(elicit) = panel.elicitation_mut() {
                elicit.focused_field = None;
            }
            panel.selection = None;
            self.focus = Focus::Agent;
            self.click_field(x, y);
        } else if let Some(hit) = panel
            .hits
            .iter()
            .find_map(|(rect, hit)| rect.contains(x, y).then(|| hit.clone()))
        {
            if !matches!(
                hit,
                Hit::HistorySearchFocus | Hit::HistoryRenameFocus | Hit::StartRenameSession(_, _)
            ) {
                panel.clear_history_focus();
            }
            match hit {
                Hit::New => {
                    if self.shell.is_some() {
                        panel.client_picker_open = !panel.client_picker_open;
                        panel.permissions_open = false;
                        self.focus = Focus::Agent;
                    } else if self.agent_project_matches() {
                        let panel = self.agent.as_mut().expect("panel in hit area");
                        panel.pending_retry = None;
                        panel.new_conversation(false);
                    }
                }
                Hit::ToggleUsagePopover => {
                    panel.usage_popover_open = !panel.usage_popover_open;
                    panel.client_picker_open = false;
                    panel.permissions_open = false;
                }
                Hit::ToggleClientPicker => {
                    panel.client_picker_open = !panel.client_picker_open;
                    panel.permissions_open = false;
                    self.focus = Focus::Agent;
                }
                Hit::NewSessionWithBackend(backend) => {
                    if let Some(bot_id) = panel.owner_bot_id.clone()
                        && self.shell.is_some()
                    {
                        self.with_shell(|shell, ctx| {
                            shell.on_new_bot_session(ctx, bot_id, backend.key().to_owned());
                        });
                    } else {
                        self.start_new_session_with_backend(backend, None, None);
                    }
                    return true;
                }
                Hit::SessionTab(backend, id) => {
                    if panel.backend != backend {
                        self.choose_agent_backend(backend);
                    }
                    if let Some(panel) = &mut self.agent {
                        panel.pending_retry = None;
                        panel.show_tab(Tab::Chat);
                        if id.starts_with("__pending__:") {
                            panel.selected = None;
                        } else {
                            panel.choose(id);
                        }
                    }
                    self.sync_antigravity_permission_pool_for_selected();
                    self.focus = Focus::Agent;
                }
                Hit::CloseSession(backend, id) => {
                    let neighbor = panel.remove_session_tab(backend, &id);
                    if let Some((next_backend, next_id)) = neighbor {
                        self.choose_agent_backend(next_backend);
                        if let Some(panel) = &mut self.agent {
                            panel.choose(next_id);
                        }
                        self.sync_antigravity_permission_pool_for_selected();
                    }
                }
                Hit::Close => self.toggle_agent(),
                Hit::Maximize if self.agent_split.open => {}
                Hit::Maximize => {
                    panel.maximized = !panel.maximized;
                    self.relayout();
                    self.request_redraw();
                }
                Hit::Split => self.toggle_agent_split(),
                Hit::Send => self.agent_send(),
                Hit::FollowUp => {
                    panel.toggle_follow_up();
                    self.ime.field_preedit.clear();
                    self.request_redraw();
                }
                Hit::ReturnToFollowUpDiff => {
                    if let Some(index) = panel
                        .follow_up_origin
                        .and_then(|id| self.editor.index_of(id))
                    {
                        self.activate_tab(index);
                    }
                }
                Hit::QueueDelete(index) => {
                    if let Some(session) = panel.current_mut() {
                        session.queue.remove(index);
                    }
                }
                Hit::QueueSend(index) => {
                    if let Some(id) = panel.selected.clone() {
                        panel.send_queued(&id, index, true);
                    }
                }
                Hit::QueueEdit(index) => {
                    if !panel.editing_queue() {
                        let previous = panel.draft_message();
                        if let Some(session) = panel.current_mut()
                            && let Some(draft) = session.queue.remove(index)
                        {
                            session.editing = Some((index, previous));
                            panel.put_draft(draft);
                            self.focus = Focus::Agent;
                        }
                    }
                }
                Hit::Complete(index) => self.agent_complete(index),
                Hit::Stop => panel.stop(),
                Hit::ForceReconnect => self.force_reconnect_agent(),
                Hit::Retry => {
                    if panel.stall_state(Instant::now(), self.config.agent_stall_timeout())
                        == Some(StallReason::Connecting)
                    {
                        self.force_reconnect_agent();
                    } else if panel.connection != Connection::Connecting && !panel.any_active() {
                        self.connect_agent();
                    }
                }
                Hit::DraftFromFollowUp(index) => {
                    if self.agent_project_matches()
                        && let Some(panel) = &mut self.agent
                        && panel.draft_from_follow_up(index)
                    {
                        self.ime.field_preedit.clear();
                        self.focus = Focus::Agent;
                        self.reset_blink();
                    }
                    self.request_redraw();
                }
                Hit::CopyMessage(index) => {
                    let text = panel.transcript().and_then(|chat| {
                        let local = index.checked_sub(chat.first)?;
                        chat.cards.get(local).map(|card| chat.full_card_text(card))
                    });
                    if let Some(text) = text
                        && self.set_clipboard_checked(text, false)
                    {
                        self.note_agent_copied(CopiedTarget::Message(index));
                    }
                }
                Hit::CopyCode(text) | Hit::CopyLabeled(_, text) => {
                    let target = CopiedTarget::Code(text.clone());
                    if self.set_clipboard_checked(text.to_string(), false) {
                        self.note_agent_copied(target);
                    }
                }
                Hit::CopyQuote(text) => {
                    let target = CopiedTarget::Quote(text.clone());
                    if self.set_clipboard_checked(text.to_string(), false) {
                        self.note_agent_copied(target);
                    }
                }
                Hit::CopyCommand(index) => {
                    let text = panel
                        .transcript()
                        .and_then(|chat| chat.card_mut(index))
                        .map(|card| card.item.text.clone());
                    if let Some(text) = text
                        && self.set_clipboard_checked(text, false)
                    {
                        self.note_agent_copied(CopiedTarget::Command(index));
                    }
                }
                Hit::CopyCommandOutput(index) => {
                    let text = panel
                        .transcript()
                        .and_then(|chat| chat.card_mut(index))
                        .map(|card| crate::view::agent::strip_ansi(&card.item.output));
                    if let Some(text) = text
                        && self.set_clipboard_checked(text, false)
                    {
                        self.note_agent_copied(CopiedTarget::CommandOutput(index));
                    }
                }
                Hit::OpenCommandOutput(index) => {
                    let item = panel
                        .transcript()
                        .and_then(|chat| chat.card_mut(index))
                        .map(|card| {
                            (
                                card.item.text.clone(),
                                card.item.output.clone(),
                                card.item.cwd.clone(),
                                card.item.exit_code,
                            )
                        });
                    if let Some((command, raw_output, cwd, exit_code)) = item {
                        let first_line = command
                            .lines()
                            .map(str::trim)
                            .find(|line| !line.is_empty())
                            .unwrap_or("");
                        let title = if first_line.is_empty() {
                            format!("Agent · {}", t!("agent-command-output"))
                        } else {
                            format!("Agent · {}", winc_agent::prefix(first_line, 28))
                        };
                        let mut content = String::new();
                        if !command.trim().is_empty() {
                            content.push_str("$ ");
                            content.push_str(command.trim_end());
                            content.push('\n');
                        }
                        if let Some(cwd) = cwd {
                            content.push_str("cwd: ");
                            content.push_str(&cwd.display().to_string());
                            content.push('\n');
                        }
                        if let Some(code) = exit_code {
                            content.push_str(&format!("exit: {code}\n"));
                        }
                        let stripped = crate::view::agent::strip_ansi(&raw_output);
                        if !content.is_empty() && !stripped.is_empty() {
                            content.push('\n');
                        }
                        content.push_str(&stripped);
                        self.editor.show_output(&title, &content);
                        self.set_focus(Focus::Editor);
                        self.relayout();
                    }
                }
                Hit::RunCommand(index) => {
                    let command = panel
                        .transcript()
                        .and_then(|chat| chat.card_mut(index))
                        .map(|card| card.item.text.clone());
                    if let Some(command) = command {
                        self.run_in_terminal(&command, false);
                    }
                }
                Hit::ToggleCommandFull(index) => {
                    panel.selection = None;
                    if let Some(chat) = panel.transcript()
                        && let Some(card) = chat.card_mut(index)
                    {
                        card.show_all_output = !card.show_all_output;
                        card.output_scroll = 0.0;
                        card.output_follow = true;
                        card.dirty = true;
                    }
                }
                Hit::Follow => {
                    if let Some(session) = panel.current_mut() {
                        session.flush_stream();
                        session.transcript.follow();
                    }
                }
                Hit::CopyApproval => {
                    let text = panel.approval().map(|approval| approval.details.clone());
                    if let Some(text) = text
                        && self.set_clipboard_checked(text, false)
                    {
                        self.note_agent_copied(CopiedTarget::Approval);
                    }
                }
                Hit::Expand(index) => {
                    panel.selection = None;
                    if let Some(chat) = panel.transcript() {
                        let mut reveal_in_box: Option<(TurnKey, f32)> = None;
                        if let Some(card) = chat.card_mut(index) {
                            card.expanded = !card.expanded;
                            card.dirty = true;
                            if card.expanded && card.is_command_card() {
                                card.output_follow = true;
                            }
                            if card.item.kind == ItemKind::User {
                                chat.anchor = Some((index, 0.0));
                            } else if card.expanded
                                && (card.in_tool_box || card.tool_box_head.is_some())
                            {
                                let turn = card.turn.clone();
                                let rel = index.saturating_sub(chat.first);
                                let mut top = 0.0_f32;
                                let row_default = winc_theme::TREE_ROW + winc_theme::BUTTON_GAP;
                                if let Some(head) = chat
                                    .cards
                                    .iter()
                                    .find(|c| c.turn == turn && c.tool_box_head.is_some())
                                    && let Some(info) = &head.tool_box_head
                                {
                                    for &m in &info.members {
                                        if m == rel {
                                            break;
                                        }
                                        let h = chat.cards[m].height;
                                        top += if h > 0.0 { h } else { row_default };
                                    }
                                    reveal_in_box = Some((turn, top));
                                }
                            }
                            chat.mark_groups_dirty();
                            chat.reset_follow_state();
                        }
                        if let Some((turn, top)) = reveal_in_box {
                            let scroll = chat.tool_box_scrolls.entry(turn).or_default();
                            scroll.offset = top;
                            scroll.follow_bottom = false;
                        }
                    }
                }
                Hit::ToggleTaskDock => {
                    if let Some(session) = panel.current_mut() {
                        session.task_dock_open = !session.task_dock_open;
                    }
                }
                Hit::AdeConfirmCancel => self.agent_confirm_reply(ADE_CONFIRM_CANCEL_TEXT),
                Hit::AdeConfirmAccept => self.agent_confirm_reply(ADE_CONFIRM_ACCEPT_TEXT),
                Hit::ToggleProcess(index) => {
                    panel.selection = None;
                    if let Some(chat) = panel.transcript()
                        && let Some(card) = chat.card_mut(index)
                        && let Some(summary) = card.process_summary
                    {
                        card.process_expanded = Some(!summary.expanded);
                        chat.mark_processes_dirty();
                        chat.reset_follow_state();
                    }
                }
                Hit::DragTableScrollbar(target, scale) => {
                    self.pointer.drag = Drag::AgentTableScrollbar {
                        target,
                        last_x: x,
                        scale,
                    };
                }
                Hit::ToggleMarkdownDetails(index, id) => {
                    if let Some(chat) = panel.transcript()
                        && let Some(card) = chat.card_mut(index)
                    {
                        if !card.toggled_markdown.remove(&id) {
                            card.toggled_markdown.insert(id);
                        }
                        card.dirty = true;
                        chat.reset_follow_state();
                        self.request_redraw();
                    }
                }
                Hit::JumpMarkdownAnchor(index, anchor) => {
                    if let Some(chat) = panel.transcript() {
                        let target = chat.card_mut(index).and_then(|card| {
                            let (y, h) = card.layout.as_ref()?.find_markdown_anchor(&anchor)?;
                            card.anchor_flash = Some((y, h, Instant::now()));
                            Some((y, h))
                        });
                        if let Some((y, _)) = target {
                            chat.anchor = Some((index, (y - 24.0).max(0.0)));
                            chat.reset_follow_state();
                            self.request_redraw();
                        }
                    }
                }
                Hit::ToggleAgentCodeWrap => {
                    self.update_state(|state| {
                        state.markdown_code_nowrap = !state.markdown_code_nowrap;
                    });
                    self.request_redraw();
                }
                Hit::RunAgentCode(code) => {
                    self.run_shell_in_terminal(&code);
                }
                Hit::ExpandAgentDiagram(source) => {
                    self.open_agent_diagram_view(source);
                }
                Hit::AgentFindFocus => {
                    panel.find_focused = true;
                    self.focus = Focus::Agent;
                    self.click_field(x, y);
                }
                Hit::AgentFindPrev => {
                    panel.step_find_match(false);
                    self.request_redraw();
                }
                Hit::AgentFindNext => {
                    panel.step_find_match(true);
                    self.request_redraw();
                }
                Hit::AgentFindClose => {
                    panel.find_open = false;
                    panel.find_focused = false;
                    panel.find_query.clear();
                    panel.find_field.set_text("");
                    panel.find_current = 0;
                    self.request_redraw();
                }
                Hit::OpenAgentImage(url) => {
                    panel.lightbox_image = Some(url);
                    self.request_redraw();
                }
                Hit::CloseAgentImage => {
                    panel.lightbox_image = None;
                    self.request_redraw();
                }
                Hit::Detach(index) => panel.remove_attachment(index),
                Hit::RemoveImage(index) => panel.remove_image(index),
                Hit::StartReview(target) => {
                    panel.start_review(target);
                }
                Hit::Compact => {
                    if panel.compact_session() {
                        self.flash(t!("agent-compact-started"));
                    }
                }
                Hit::RevertAll => self.agent_revert_all(),
                Hit::RevertFile(path) => {
                    let turn = panel.current().and_then(|s| s.change_turn.clone());
                    self.agent_revert_files(vec![path], turn);
                }
                Hit::HistorySearchFocus => {
                    panel.focus_history_filter();
                    self.focus = Focus::Agent;
                    self.click_field(x, y);
                }
                Hit::HistorySearchClear => {
                    panel.clear_history_filter();
                    self.focus = Focus::Agent;
                }
                Hit::HistoryBackendFilter(filter) => {
                    panel.history_ui.backend_filter = filter;
                    panel.scroll = 0.0;
                    if let Some(backend) = filter {
                        self.fetch_all_agent_histories(Some(backend));
                    }
                }
                Hit::HistoryRenameFocus => {
                    self.focus = Focus::Agent;
                    self.click_field(x, y);
                }
                Hit::StartRenameSession(backend, id) => {
                    panel.start_rename_session_for(backend, id);
                    self.focus = Focus::Agent;
                }
                Hit::ArchiveSession(backend, id) => {
                    if panel.pending_for(backend, &id) {
                        self.flash(t!("agent-archive-busy"));
                    } else {
                        panel.archive_session_for(backend, id);
                    }
                }
                Hit::ForkSession(backend, id) => {
                    self.fork_agent_history_session(backend, id);
                }
                Hit::TogglePermissions => {
                    panel.worktree_open = false;
                    panel.permissions_open = true;
                    self.focus = Focus::Agent;
                }
                Hit::SetPermissions(_)
                | Hit::ToggleAntigravitySkipPermissions
                | Hit::SetMode(_) => {}
                Hit::ToggleWorktrees => {
                    panel.permissions_open = false;
                    panel.worktree_open = true;
                    self.focus = Focus::Agent;
                    self.refresh_agent_worktrees();
                }
                Hit::SelectWorktree(target) => self.choose_agent_worktree(target),
                Hit::WorkspaceTab(path) => {
                    if !self
                        .editor
                        .root()
                        .is_some_and(|root| winc_editor::same_folder(root, &path))
                    {
                        self.switch_worktree(&path);
                    }
                }
                Hit::CloseWorkspace(path) => {
                    if self.experiment_index(&path).is_some() {
                        self.open_context_menu(
                            crate::app::input::context_menu::MenuTarget::WorkspaceTab(path),
                            (x, y),
                        );
                    } else {
                        self.close_workspace(&path);
                    }
                }
                Hit::CreateWorktree => self.create_agent_worktree(),
                Hit::ElicitSelect(field, value) => {
                    if let Some(elicit) = panel.elicitation_mut() {
                        elicit.select_single(field, value);
                    }
                }
                Hit::ElicitToggle(field, value) => {
                    if let Some(elicit) = panel.elicitation_mut() {
                        elicit.toggle_multi(field, value);
                    }
                }
                Hit::ElicitBool(field) => {
                    if let Some(elicit) = panel.elicitation_mut() {
                        elicit.toggle_bool(field);
                    }
                }
                Hit::ElicitFocusField(field) => {
                    if let Some(elicit) = panel.elicitation_mut()
                        && field < elicit.texts.len()
                    {
                        elicit.focused_field = Some(field);
                        self.focus = Focus::Agent;
                        self.click_field(x, y);
                    }
                }
                Hit::ElicitSubmit => panel.submit_elicitation(),
                Hit::ElicitDecline => panel.respond_elicitation(ElicitationResponse::Decline),
                Hit::ElicitCancel => panel.respond_elicitation(ElicitationResponse::Cancel),
                Hit::ChooseBackend(backend) => self.choose_agent_backend(backend),
                Hit::Show(tab) => {
                    if tab == Tab::History && panel.tab != Tab::History {
                        self.open_agent_history();
                    } else {
                        panel.show_tab(if panel.tab == tab { Tab::Chat } else { tab });
                    }
                }
                Hit::ChooseSession(backend, id) => {
                    self.open_agent_history_session(backend, id);
                }
                Hit::ChooseModel(id) => panel.choose_model(id),
                Hit::ChooseEffort(effort) => panel.choose_effort(effort),
                Hit::More => panel.next_page(),
                Hit::Older => panel.load_older(),
                Hit::WorkspacePromptConfirm | Hit::WorkspacePromptCancel => {}
                Hit::SwitchProject => {
                    if !panel.any_active() {
                        self.connect_agent();
                    }
                }
                Hit::Open(link, diff) => self.agent_open_link(link, diff),
                Hit::OpenUrl(url) => self.agent_open_url(url),
                Hit::Decide(approval, decision) => {
                    panel.submit(Command::Approve { approval, decision });
                }
            }
            self.persist_agent_preferences();
        } else if y < TOP_BAR_END {
            return false;
        } else if let Some((card, point, words, paragraphs, section_len)) =
            agent_text_hit_at(panel, x, y).map(|hit| {
                (
                    hit.card,
                    hit.position(x),
                    hit.words.clone(),
                    hit.paragraphs.clone(),
                    hit.section_len,
                )
            })
        {
            let clicks = self.click_count(x, y);
            let (anchor, head) =
                expanded_text_selection(point, clicks, &words, &paragraphs, section_len);
            let panel = self.agent.as_mut().expect("agent hit area");
            panel.selection = Some(TextSelection { card, anchor, head });
            self.focus = Focus::Agent;
            self.pointer.drag = if clicks == 1 {
                Drag::AgentText
            } else {
                Drag::None
            };
        } else {
            panel.clear_history_focus();
            panel.selection = None;
        }
        self.request_redraw();
        true
    }

    pub(in crate::app) fn agent_cursor_icon(
        &self,
        x: f32,
        y: f32,
    ) -> Option<winit::window::CursorIcon> {
        use winit::window::CursorIcon;
        let panel = self.agent.as_ref().filter(|p| p.shown)?;
        if matches!(self.pointer.drag, Drag::AgentText) {
            return Some(CursorIcon::Text);
        }
        if matches!(self.pointer.drag, Drag::AgentTableScrollbar { .. }) {
            return Some(CursorIcon::Default);
        }
        if !panel.rects.body.contains(x, y) {
            return None;
        }
        if self.field_at(x, y).is_some() {
            return Some(CursorIcon::Text);
        }
        if panel.workspace_prompt_open() {
            let on_btn = panel.hits.iter().any(|(rect, hit)| {
                rect.contains(x, y)
                    && matches!(
                        hit,
                        Hit::SelectWorktree(_)
                            | Hit::WorkspacePromptConfirm
                            | Hit::WorkspacePromptCancel
                    )
            });
            return Some(if on_btn {
                CursorIcon::Pointer
            } else {
                CursorIcon::Default
            });
        }
        if panel.client_picker_open {
            let on_btn = panel.hits.iter().any(|(rect, hit)| {
                rect.contains(x, y) && matches!(hit, Hit::NewSessionWithBackend(_))
            });
            return Some(if on_btn {
                CursorIcon::Pointer
            } else {
                CursorIcon::Default
            });
        }
        if panel.worktree_open {
            let on_btn = panel.hits.iter().any(|(rect, hit)| {
                rect.contains(x, y) && matches!(hit, Hit::SelectWorktree(_) | Hit::CreateWorktree)
            });
            return Some(if on_btn {
                CursorIcon::Pointer
            } else {
                CursorIcon::Default
            });
        }
        if let Some(hit) = panel
            .hits
            .iter()
            .find_map(|(rect, hit)| rect.contains(x, y).then_some(hit))
        {
            return Some(match hit {
                Hit::HistorySearchFocus
                | Hit::HistoryRenameFocus
                | Hit::ElicitFocusField(_)
                | Hit::AgentFindFocus => CursorIcon::Text,
                Hit::DragTableScrollbar(..) | Hit::SetPermissions(_) => CursorIcon::Default,
                Hit::TogglePermissions if panel.permissions_open => CursorIcon::Default,
                _ => CursorIcon::Pointer,
            });
        }
        if agent_text_hit_at(panel, x, y).is_some() {
            return Some(CursorIcon::Text);
        }
        Some(CursorIcon::Default)
    }

    pub(in crate::app) fn drag_agent_text(&mut self, x: f32, y: f32) {
        let Some(panel) = &mut self.agent else { return };
        let Some(selection) = &mut panel.selection else {
            return;
        };
        let distance = |value: f32, start: f32, end: f32| (start - value).max(value - end).max(0.0);
        if let Some(hit) = panel
            .text_hits
            .iter()
            .filter(|hit| hit.card == selection.card)
            .min_by(|a, b| {
                let score = |hit: &TextHit| {
                    (
                        (y - hit.rect.y - hit.rect.h * 0.5).abs(),
                        distance(x, hit.rect.x, hit.rect.right()),
                    )
                };
                let a = score(a);
                let b = score(b);
                a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
            })
        {
            selection.head = hit.position(x);
            self.request_redraw();
        }
    }

    pub(crate) fn poll_agent_markdown_images(&mut self) {
        let mut changed = false;
        let drain = |panel: &mut Panel| -> bool {
            let mut any = false;
            while let Ok((key, result)) = panel.markdown_image_rx.try_recv() {
                any = true;
                match result {
                    Ok(picture) => {
                        panel.markdown_images.insert(
                            key,
                            winc_typeset::ImageSlot::Ready {
                                width: picture.width,
                                height: picture.height,
                                density: picture.density,
                                picture: Some(picture),
                                pixels: Vec::new(),
                                drawing: Vec::new(),
                            },
                        );
                    }
                    Err(_) => {
                        panel
                            .markdown_images
                            .insert(key, winc_typeset::ImageSlot::Failed);
                    }
                }
            }
            any
        };
        if let Some(panel) = &mut self.agent {
            changed |= drain(panel);
        }
        if let Some(peer) = &mut self.agent_split.peer {
            changed |= drain(peer);
        }
        if changed {
            self.request_redraw();
        }
    }

    pub(crate) fn request_agent_markdown_image(&mut self, url: &str) {
        let Some(panel) = &mut self.agent else {
            return;
        };
        if panel.markdown_images.contains_key(url) {
            return;
        }
        if crate::app::preview::markdown::targets::is_remote(url) {
            return;
        }
        let is_data = winc_preview::image::is_data_url(url);
        let root = panel
            .selected_worktree
            .as_deref()
            .or(panel.workspace_root.as_deref())
            .or(panel.root.as_deref());
        let local_path = if is_data {
            None
        } else {
            let Some(root) = root else {
                panel
                    .markdown_images
                    .insert(url.to_owned(), winc_typeset::ImageSlot::Failed);
                return;
            };
            let decoded = crate::app::preview::markdown::percent_decode(url);
            let candidate = Path::new(decoded.as_str());
            let Some(resolved) = editor::resolve_agent_link_path(root, candidate) else {
                panel
                    .markdown_images
                    .insert(url.to_owned(), winc_typeset::ImageSlot::Failed);
                return;
            };
            Some(resolved)
        };
        panel
            .markdown_images
            .insert(url.to_owned(), winc_typeset::ImageSlot::Loading);
        let key = url.to_owned();
        let tx = panel.markdown_image_tx.clone();
        let proxy = self.link.proxy.clone();
        let data_url = is_data.then(|| url.to_owned());
        winc_editor::background::spawn(move || {
            let result = if let Some(data) = data_url {
                crate::app::preview::markdown::targets::load_data_image(&data)
            } else if let Some(path) = local_path {
                if winc_preview::image::is_svg(&path) {
                    winc_backend::fs::read_to_string(&path)
                        .map_err(|e| e.to_string())
                        .and_then(|text| {
                            winc_preview::svg::load(
                                &text,
                                path.parent(),
                                Some(crate::app::preview::images::system_glyphs()),
                            )
                        })
                } else {
                    winc_preview::image::load(&path)
                }
            } else {
                Err("unsupported image source".to_owned())
            };
            if tx.send((key, result.map(std::sync::Arc::new))).is_ok()
                && let Some(proxy) = proxy
            {
                let _ = proxy.send_event(UserEvent::ImageReady);
            }
        });
    }

    pub(in crate::app) fn agent_context_target(
        &mut self,
        x: f32,
        y: f32,
    ) -> Option<crate::app::input::context_menu::MenuTarget> {
        let panel = self.agent.as_mut()?;
        if !panel.shown || !panel.viewport.contains(x, y) {
            return None;
        }
        let has_selection = panel.selection.is_some_and(|s| s.anchor != s.head);
        let hit_card = panel
            .text_hits
            .iter()
            .find(|hit| hit.rect.contains(x, y))
            .map(|hit| hit.card)
            .or_else(|| panel.selection.map(|s| s.card));
        let mut link = None;
        let mut code = None;
        let mut diagram = None;
        let mut command = None;
        for (rect, hit) in &panel.hits {
            if !rect.contains(x, y) {
                continue;
            }
            match hit {
                Hit::OpenUrl(url) => {
                    link.get_or_insert_with(|| url.clone());
                }
                Hit::Open(parsed, _) => {
                    link.get_or_insert_with(|| parsed.path_str().into_owned());
                }
                Hit::CopyCode(text) => {
                    code.get_or_insert_with(|| text.clone());
                }
                Hit::RunAgentCode(text) => {
                    command.get_or_insert_with(|| text.clone());
                }
                Hit::ExpandAgentDiagram(text) => {
                    diagram.get_or_insert_with(|| text.clone());
                }
                _ => continue,
            };
        }
        let card = hit_card?;
        let show_raw = panel.transcript().and_then(|chat| {
            let local = card.checked_sub(chat.first)?;
            let item = chat.cards.get(local)?;
            matches!(item.item.kind, ItemKind::Message | ItemKind::Commentary)
                .then_some(item.show_raw)
        })?;
        Some(crate::app::input::context_menu::MenuTarget::AgentMessage {
            card,
            has_selection,
            link,
            code,
            diagram,
            command,
            show_raw,
        })
    }

    pub(super) fn copy_agent_text(&mut self) -> bool {
        let Some(panel) = &mut self.agent else {
            return false;
        };
        let Some(selection) = panel.selection.filter(|s| s.anchor != s.head) else {
            return false;
        };
        let Some(layout) = panel
            .transcript()
            .and_then(|chat| chat.card_mut(selection.card))
            .and_then(|card| card.layout.as_ref())
        else {
            return false;
        };
        let text = layout.selected_text(selection);
        if text.is_empty() {
            return false;
        }
        self.set_clipboard(text, false);
        true
    }

    pub(in crate::app) fn resize_agent(&mut self, x: f32, grab: f32) {
        let max_width = (self.agent_available_width() * 0.8).floor();
        let min_width = MIN_WIDTH.min(max_width);
        if let Some(panel) = &mut self.agent {
            panel.width = (panel.rects.body.right() - x + grab).clamp(min_width, max_width);
            self.relayout();
            self.request_redraw();
        }
    }

    fn agent_available_width(&self) -> f32 {
        let left = (self.layout.sidebar.right() + ISLAND_GAP).max(ISLAND_MARGIN);
        (self.layout.window.right() - ISLAND_MARGIN - left).max(0.0)
    }

    pub(in crate::app) fn sync_agent_preferences(&mut self) {
        let sync_panel = |panel: &mut Panel, state: &winc_config::State| {
            let saved = panel.saved_preferences.clone();
            let default_model = panel.default_model.clone();
            let default_effort = panel.default_effort.clone();
            let dirty = panel.preferences_dirty;
            panel.apply_saved_preferences(state);
            if dirty {
                panel.saved_preferences = saved;
                panel.default_model = default_model;
                panel.default_effort = default_effort;
                panel.preferences_dirty = true;
            }
            for parked in panel.parked_backends.values_mut() {
                let saved = parked.saved_preferences.clone();
                let default_model = parked.default_model.clone();
                let default_effort = parked.default_effort.clone();
                let dirty = parked.preferences_dirty;
                parked.apply_saved_preferences(state);
                if dirty {
                    parked.saved_preferences = saved;
                    parked.default_model = default_model;
                    parked.default_effort = default_effort;
                    parked.preferences_dirty = true;
                }
            }
        };
        for panel in self.agent.iter_mut().chain(&mut self.agent_split.peer) {
            sync_panel(panel, &self.state);
        }
    }

    pub(in crate::app) fn persist_agent_preferences(&mut self) {
        let mut updates = Vec::new();
        let mut session_updates = Vec::new();
        let collect =
            |panel: &mut Panel,
             updates: &mut Vec<(String, winc_config::AgentPreferences)>,
             session_updates: &mut Vec<(String, winc_config::AgentSessionPreferences)>| {
                if std::mem::take(&mut panel.preferences_dirty) {
                    updates.push((
                        panel.backend.key().to_owned(),
                        panel.saved_preferences.clone(),
                    ));
                }
                for (key, prefs) in std::mem::take(&mut panel.dirty_session_preferences) {
                    session_updates.push((key, prefs));
                }
                for parked in panel
                    .parked_backends
                    .values_mut()
                    .chain(panel.dispatch_antigravity_panels.iter_mut())
                {
                    if std::mem::take(&mut parked.preferences_dirty) {
                        updates.push((
                            parked.backend.key().to_owned(),
                            parked.saved_preferences.clone(),
                        ));
                    }
                    for (key, prefs) in std::mem::take(&mut parked.dirty_session_preferences) {
                        session_updates.push((key, prefs));
                    }
                }
            };
        if let Some(panel) = &mut self.agent {
            collect(panel, &mut updates, &mut session_updates);
        }
        if updates.is_empty() && session_updates.is_empty() {
            return;
        }
        self.update_state(move |state| {
            for (key, prefs) in updates {
                if prefs.is_empty() {
                    state.agent_preferences.remove(&key);
                } else {
                    state.agent_preferences.insert(key, prefs);
                }
            }
            for (key, prefs) in session_updates {
                state.remember_agent_session_preferences(key, prefs);
            }
        });
        self.sync_agent_preferences();
    }

    fn choose_agent_backend(&mut self, backend: Backend) {
        self.persist_agent_preferences();
        let Some(panel) = self.agent.as_mut() else {
            return;
        };
        if panel.backend == backend {
            panel.show_tab(Tab::Chat);
            return;
        }
        if self.shell.is_none() && panel.backend_switch_blocked() {
            return;
        }

        let mut parked = std::mem::take(&mut panel.parked_backends);
        let dispatch_panels = std::mem::take(&mut panel.dispatch_antigravity_panels);
        let mut next = parked.remove(&backend).unwrap_or_else(|| {
            let mut next = Box::new(Panel::new());
            next.backend = backend;
            next
        });
        next.plan_only = panel.plan_only;
        next.permissions = self.state.agent_permissions;
        next.apply_saved_preferences(&self.state);
        next.rects = panel.rects;
        next.shown = panel.shown;
        next.width = panel.width;
        next.maximized = panel.maximized;
        next.owner_bot_id = panel.owner_bot_id.clone();
        next.bot_mentions = panel.bot_mentions.clone();
        next.workspace_root = panel.workspace_root.clone();
        next.git_repo = panel.git_repo.clone();
        next.selected_worktree = panel.selected_worktree.clone();
        next.worktrees = panel.worktrees.clone();
        next.worktree_creating = panel.worktree_creating;
        next.worktree_open = false;
        next.client_picker_open = false;
        next.auto_create_session = panel.auto_create_session;
        next.show_tab(Tab::Chat);
        panel.show_tab(Tab::Chat);
        let mut old = std::mem::replace(panel, next);
        old.clear_render_caches();
        old.limit_transcripts();
        parked.insert(old.backend, old);
        panel.parked_backends = parked;
        panel.dispatch_antigravity_panels = dispatch_panels;
        let expected_root = panel
            .selected_worktree
            .as_ref()
            .or(panel.workspace_root.as_ref());
        let reconnect =
            panel.provider.is_none() || (!panel.standalone && panel.root.as_ref() != expected_root);
        if reconnect
            || !self
                .agent
                .as_ref()
                .is_some_and(|panel| self.agent_matches_workspace(panel))
        {
            self.connect_agent();
        } else {
            self.poll_agent();
        }
        self.request_redraw();
    }

    /// 打开历史会话视图，并并行刷新/后台探测当前工作区下所有可用客户端的历史记录。
    pub(super) fn open_agent_history(&mut self) {
        if let Some(panel) = self.agent.as_mut() {
            panel.show_tab(Tab::History);
        }
        self.fetch_all_agent_histories(None);
        self.request_redraw();
    }

    /// 在后台静默连接当前工作区下尚未连接的客户端并拉取第一页历史会话（未安装或连接失败时静默跳过）。
    fn fetch_all_agent_histories(&mut self, retry_backend: Option<Backend>) {
        let Some(panel) = self.agent.as_ref() else {
            return;
        };
        let active_backend = panel.backend;
        let standalone = panel.standalone;
        let workspace_root = panel.workspace_root.clone();
        let selected_worktree = panel.selected_worktree.clone();
        let git_repo = panel.git_repo.clone();
        let worktrees = panel.worktrees.clone();
        let active_root = panel.root.clone();
        let shown = panel.shown;
        let width = panel.width;
        let maximized = panel.maximized;
        let rects = panel.rects;
        let plan_only = panel.plan_only;
        let auto_create_session = false;
        let executable = self.config.agent_executable.as_deref().map(PathBuf::from);
        let permissions = self.state.agent_permissions;
        let in_shell = self.shell.is_some();

        for backend in Backend::ALL {
            if backend == active_backend {
                if retry_backend == Some(backend)
                    && let Some(panel) = self.agent.as_mut()
                    && panel.connection == Connection::Ready
                {
                    panel.refresh_history();
                }
                continue;
            }
            let standalone_dir = match backend {
                Backend::Codex => "codex-chat",
                Backend::Claude => "claude-chat",
                Backend::Antigravity => "antigravity-chat",
                Backend::OpenCode => "opencode-chat",
            };
            let target_root = if standalone {
                winc_config::config_path().map(|path| path.with_file_name(standalone_dir))
            } else {
                selected_worktree
                    .clone()
                    .or_else(|| workspace_root.clone())
                    .or_else(|| active_root.clone())
            };
            let Some(root) = target_root else {
                continue;
            };
            if winc_backend::is_remote(&root) {
                continue;
            }
            let Some(panel) = self.agent.as_mut() else {
                return;
            };
            let existing_matches = panel.parked_backends.get(&backend).is_some_and(|parked| {
                parked.standalone == standalone
                    && parked
                        .root
                        .as_ref()
                        .is_some_and(|r| r == &root || winc_editor::same_folder(r, &root))
            });
            if existing_matches {
                let parked = panel.parked_backends.get_mut(&backend).expect("checked");
                if parked.connection == Connection::Ready {
                    parked.refresh_history();
                    continue;
                }
                if parked.provider.is_some() || parked.connection == Connection::Connecting {
                    continue;
                }
                if parked.history_probe_failed && retry_backend != Some(backend) {
                    continue;
                }
            }
            let Some(proxy) = self.link.proxy.clone() else {
                continue;
            };
            let parked = panel.parked_backends.entry(backend).or_insert_with(|| {
                let mut next = Box::new(Panel::new());
                next.backend = backend;
                next
            });
            if !existing_matches {
                parked.catalog = Catalog::default();
                parked.conversations.clear();
                parked.selected = None;
                parked.opening = None;
            }
            parked.backend = backend;
            parked.root = Some(root.clone());
            parked.workspace_root = workspace_root.clone();
            parked.git_repo = git_repo.clone();
            parked.selected_worktree = selected_worktree.clone();
            parked.worktrees = worktrees.clone();
            parked.standalone = standalone;
            parked.shown = shown;
            parked.width = width;
            parked.maximized = maximized;
            parked.rects = rects;
            parked.plan_only = plan_only;
            parked.permissions = permissions;
            parked.auto_create_session = auto_create_session;
            parked.pending_new_session = false;
            parked.accepts_images = backend == Backend::Codex;
            parked.apply_saved_preferences(&self.state);
            parked.history_probe_failed = false;
            parked.waiting_for_proxy = false;
            parked.error = None;

            let shell = self.format.formatter.shell().clone();
            let wake_proxy = proxy.clone();
            let wake = move || {
                let _ = wake_proxy.send_event(UserEvent::Agent(AgentEvent::Batch));
            };
            let resolve_env = match agent_env_resolver(shell, winc_backend::is_remote(&root)) {
                Ok(resolver) => resolver,
                Err(err) => {
                    parked.provider = None;
                    parked.provider_skip_permissions = None;
                    parked.connection = Connection::Unavailable;
                    parked.history_probe_failed = true;
                    parked.waiting_for_proxy = true;
                    parked.error = Some(err);
                    continue;
                }
            };
            let skip_permissions =
                backend == Backend::Antigravity && parked.current_skip_permissions();
            parked.antigravity_skip_permissions = skip_permissions;
            let connection = if in_shell && !standalone {
                backend.connect_pooled_with_env(
                    root,
                    executable.clone(),
                    resolve_env,
                    skip_permissions,
                    wake,
                )
            } else {
                backend.connect_with_env(
                    root,
                    standalone,
                    executable.clone(),
                    resolve_env,
                    skip_permissions,
                    wake,
                )
            };
            match connection {
                Ok(provider) => {
                    parked.provider = Some(provider);
                    parked.provider_skip_permissions =
                        (backend == Backend::Antigravity).then_some(skip_permissions);
                    parked.connection = Connection::Connecting;
                    parked.connecting_since = Some(Instant::now());
                }
                Err(_) => {
                    parked.provider = None;
                    parked.provider_skip_permissions = None;
                    parked.connection = Connection::Unavailable;
                    parked.history_probe_failed = true;
                }
            }
        }
    }

    /// 从合并历史列表中打开指定客户端的历史会话（若属于其他客户端，先切换后端再恢复）。
    pub(super) fn open_agent_history_session(&mut self, backend: Backend, id: String) {
        let need_switch = self
            .agent
            .as_ref()
            .is_some_and(|panel| panel.backend != backend);
        if need_switch {
            self.choose_agent_backend(backend);
            if self
                .agent
                .as_ref()
                .is_none_or(|panel| panel.backend != backend)
            {
                return;
            }
        }
        if let Some(panel) = self.agent.as_mut() {
            panel.pending_retry = None;
            panel.pending_new_session = false;
            panel.clear_history_focus();
            panel.show_tab(Tab::Chat);
            if panel.connection != Connection::Ready {
                panel.selected = Some(id);
            } else {
                panel.choose(id);
            }
        }
        self.sync_antigravity_permission_pool_for_selected();
    }

    /// 从合并历史列表中分叉指定客户端的历史会话（若属于其他客户端，先切换后端再分叉）。
    fn fork_agent_history_session(&mut self, backend: Backend, id: String) {
        let need_switch = self
            .agent
            .as_ref()
            .is_some_and(|panel| panel.backend != backend);
        if need_switch {
            self.choose_agent_backend(backend);
            if self
                .agent
                .as_ref()
                .is_none_or(|panel| panel.backend != backend)
            {
                return;
            }
        }
        if let Some(panel) = self.agent.as_mut() {
            panel.fork_session(id);
        }
    }

    pub(super) fn refresh_agent_worktrees(&mut self) {
        let Some(repo) = self.agent.as_ref().and_then(|panel| panel.git_repo.clone()) else {
            return;
        };
        if self.link.proxy.is_none() && self.git.tool.get().is_none() {
            // In unit tests without a running event loop, only spawn git if a tool was explicitly
            // configured or avoid slowing down unrelated snapshot tests.
            return;
        }
        let sender = self.agent_worktrees.sender.clone();
        self.spawn_git(UserEvent::Agent(AgentEvent::Worktrees), move |tool| {
            let worktrees = match tool {
                Ok(git) if git.reaches(&repo) => {
                    let cancel = winc_editor::format::Cancel::default();
                    Ok(git.worktrees(&repo, &cancel).unwrap_or_default())
                }
                _ => Err(()),
            };
            let _ = sender.send(WorktreeOutcome::Listed { repo, worktrees });
        });
    }

    pub(crate) fn choose_agent_worktree(&mut self, target: Option<PathBuf>) {
        let Some(current) = self.editor.root().map(Path::to_path_buf) else {
            return;
        };
        if let Some(panel) = self.agent.as_mut() {
            panel.worktree_open = false;
        }
        self.switch_worktree(target.as_deref().unwrap_or(&current));
    }

    fn create_agent_worktree(&mut self) {
        let Some(panel) = self.agent.as_mut() else {
            return;
        };
        if panel.worktree_creating {
            return;
        }
        let Some(repo) = panel.git_repo.clone() else {
            return;
        };
        panel.worktree_creating = true;
        panel.worktree_open = false;
        let sender = self.agent_worktrees.sender.clone();
        let worktree_root = self.config.git_worktree_root.clone();
        let copy_globs = self.config.git_worktree_copy.clone();
        let trusted_fp = self.state.trusted_repo(&repo);
        self.spawn_git(UserEvent::Agent(AgentEvent::Worktrees), move |tool| {
            let result = (|| -> Result<(PathBuf, Vec<winc_editor::git::Worktree>), String> {
                let git = tool.map_err(|e| e.to_string())?;
                if !git.reaches(&repo) {
                    return Err(winc_editor::git::Unavailable::NotInstalled.to_string());
                }
                if let Some(fp) = trusted_fp {
                    git.trust(&repo, fp);
                }
                let cancel = winc_editor::format::Cancel::default();
                let existing = git.worktrees(&repo, &cancel).unwrap_or_default();
                let branches = git.branches(&repo, &cancel).unwrap_or_default();
                let main = existing
                    .first()
                    .map(|w| w.path.as_path())
                    .unwrap_or(repo.as_path());
                let branch = next_agent_worktree_branch(&branches, &existing);
                let home = winc_editor::remote_env::home_dir(main);
                let dir = winc_editor::git::worktree_dir(
                    main,
                    worktree_root.as_deref(),
                    home.as_deref(),
                    &branch,
                );
                git.create_experiment(&repo, &dir, &branch, None)?;
                let _ = git.copy_ignored(&repo, &dir, &copy_globs, &cancel);
                let refreshed = git.worktrees(&repo, &cancel).unwrap_or_default();
                let dir = winc_config::files::canonicalize(&dir).unwrap_or(dir);
                let path = refreshed
                    .iter()
                    .find(|w| w.branch() == Some(branch.as_str()))
                    .map(|w| w.path.clone())
                    .unwrap_or(dir);
                Ok((path, refreshed))
            })();
            let _ = sender.send(WorktreeOutcome::Created { repo, result });
        });
        self.request_redraw();
    }

    pub(in crate::app) fn poll_agent_worktrees(&mut self) {
        let mut outcomes = Vec::new();
        while let Ok(outcome) = self.agent_worktrees.receiver.try_recv() {
            outcomes.push(outcome);
        }
        if outcomes.is_empty() {
            return;
        }
        let apply_list =
            |panel: &mut Panel,
             repo: &Path,
             worktrees: &Result<Vec<winc_editor::git::Worktree>, ()>| {
                if panel.git_repo.as_deref() == Some(repo) {
                    match worktrees {
                        Ok(list) => panel.worktrees = list.clone(),
                        Err(()) => {
                            panel.git_repo = None;
                            panel.selected_worktree = None;
                            panel.worktrees.clear();
                            panel.worktree_open = false;
                            panel.worktree_creating = false;
                        }
                    }
                }
                for parked in panel.parked_backends.values_mut() {
                    if parked.git_repo.as_deref() == Some(repo) {
                        match worktrees {
                            Ok(list) => parked.worktrees = list.clone(),
                            Err(()) => {
                                parked.git_repo = None;
                                parked.selected_worktree = None;
                                parked.worktrees.clear();
                            }
                        }
                    }
                }
            };
        for outcome in outcomes {
            match outcome {
                WorktreeOutcome::Listed { repo, worktrees } => {
                    for panel in self.agent.iter_mut().chain(&mut self.agent_split.peer) {
                        apply_list(panel, &repo, &worktrees);
                    }
                }
                WorktreeOutcome::Created { repo, result } => {
                    for panel in self.agent.iter_mut().chain(&mut self.agent_split.peer) {
                        if panel.git_repo.as_deref() == Some(repo.as_path()) {
                            panel.worktree_creating = false;
                        }
                    }
                    match result {
                        Ok((path, list)) => {
                            let ok_list = Ok(list.clone());
                            for panel in self.agent.iter_mut().chain(&mut self.agent_split.peer) {
                                apply_list(panel, &repo, &ok_list);
                            }
                            if self.agent.as_ref().and_then(|p| p.git_repo.as_deref())
                                == Some(repo.as_path())
                            {
                                self.git.root = Some(repo.clone());
                                self.git.worktrees = list;
                                self.choose_agent_worktree(Some(path));
                                self.git_refresh();
                            } else if self.git.root.as_deref() == Some(repo.as_path()) {
                                self.git_refresh();
                            }
                        }
                        Err(error) => {
                            let message =
                                t!("agent-worktree-create-failed", error = error.as_str());
                            self.flash(message);
                        }
                    }
                }
            }
        }
        self.request_redraw();
    }
}

/// `state.json` 里一个 Agent 会话的键：Agent 标识加会话 ID，避免不同后端撞号。
fn agent_usage_key(backend: Backend, session: &str) -> String {
    format!("{}:{session}", backend.key())
}

/// 在 `panel.text_hits` 中查找 `(x, y)` 命中的可选文字片段；
/// 若未精确命中但位于对话视口内的行间细缝或行尾/边框内侧空白，则吸附到同行最近片段。
fn agent_text_hit_at(panel: &Panel, x: f32, y: f32) -> Option<&TextHit> {
    if let Some(hit) = panel.text_hits.iter().find(|hit| hit.rect.contains(x, y)) {
        return Some(hit);
    }
    if !panel.viewport.contains(x, y) {
        return None;
    }
    let h_dist = |rect: Rect| (rect.x - x).max(x - rect.right()).max(0.0);
    let v_dist = |rect: Rect| (rect.y - y).max(y - rect.bottom()).max(0.0);
    panel
        .text_hits
        .iter()
        .filter(|hit| v_dist(hit.rect) <= 4.0 && h_dist(hit.rect) <= 18.0)
        .min_by(|a, b| {
            v_dist(a.rect)
                .total_cmp(&v_dist(b.rect))
                .then_with(|| h_dist(a.rect).total_cmp(&h_dist(b.rect)))
        })
}

/// 判断新上报的面板额度窗口是否应该替换已收集的同一后端额度窗口：
/// - 优先保留包含未过期窗口的集合（避免停放面板的过期 `0%` 覆盖新窗口）；
/// - 按 5h 窗口（否则全局最大 `resets_at`）比较重置周期，更新的周期优先；
/// - 同一周期内取最低剩余百分比（更接近最新消耗），并列时取窗口数量更多者。
fn should_replace_quota_windows(
    existing: &[crate::shell::ShellAgentQuotaWindow],
    candidate: &[crate::shell::ShellAgentQuotaWindow],
    now: u64,
) -> bool {
    if candidate.is_empty() {
        return false;
    }
    if existing.is_empty() {
        return true;
    }
    let is_expired =
        |w: &crate::shell::ShellAgentQuotaWindow| w.remaining <= 0.0 && w.resets_at.is_some_and(|ts| ts <= now);
    let existing_active = existing.iter().any(|w| !is_expired(w));
    let candidate_active = candidate.iter().any(|w| !is_expired(w));
    if candidate_active != existing_active {
        return candidate_active;
    }

    let period_reset = |windows: &[crate::shell::ShellAgentQuotaWindow]| {
        windows
            .iter()
            .filter(|w| w.minutes == 300)
            .filter_map(|w| w.resets_at)
            .max()
            .or_else(|| windows.iter().filter_map(|w| w.resets_at).max())
    };
    if let (Some(old_reset), Some(new_reset)) = (period_reset(existing), period_reset(candidate))
        && old_reset != new_reset
    {
        return new_reset > old_reset;
    }

    let min_remaining = |windows: &[crate::shell::ShellAgentQuotaWindow]| {
        windows
            .iter()
            .filter(|w| !is_expired(w))
            .map(|w| w.remaining)
            .reduce(f64::min)
            .or_else(|| windows.iter().map(|w| w.remaining).reduce(f64::min))
    };
    match (min_remaining(existing), min_remaining(candidate)) {
        (None, Some(_)) => true,
        (Some(old), Some(new)) => {
            new < old || (new == old && candidate.len() > existing.len())
        }
        _ => false,
    }
}

/// 当前时间的 Unix 秒数，用于判断 token 用量条目的新旧。
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}
