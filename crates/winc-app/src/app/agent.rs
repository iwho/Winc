//! Window-owned state and event handling for the native Codex panel.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::{Duration, Instant};

mod actions;
mod attachments;
mod composer;
mod editor;
mod events;
mod follow_up;
pub(crate) mod harness;
mod heights;
mod keyboard;
mod management;
mod memory;
pub(crate) mod pet;
mod revert;
mod scrollbar;
mod sessions;
mod stream;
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

const MIN_WIDTH: f32 = 240.0;
const MAX_CARDS: usize = 10_000;
const MAX_TRANSCRIPT_BYTES: usize = 8 * 1024 * 1024;
const ESTIMATED_HEIGHT: f32 = 52.0;
const MAX_BODY: usize = winc_agent::MAX_PROMPT;
const MAX_OUTPUT: usize = 24 * 1024;
const PARKED_PROVIDER_GRACE: Duration = Duration::from_secs(30);

pub(crate) const PROCESS_ROW: f32 = 28.0;
const PROCESS_COLLAPSE: Duration = Duration::from_millis(300);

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
    fn release_expired_idle_provider(&mut self, now: Instant) {
        for (panel, idle) in [
            (&mut self.primary, &mut self.idle_since),
            (&mut self.secondary, &mut self.secondary_idle_since),
        ] {
            let Some(panel) = panel else { continue };
            if panel.provider.is_none() || panel.any_active() {
                *idle = None;
            } else if now.saturating_duration_since(*idle.get_or_insert(now))
                >= PARKED_PROVIDER_GRACE
            {
                panel.provider = None;
                *idle = None;
            }
        }
    }

    fn next_provider_release(&self) -> Option<Instant> {
        [self.idle_since, self.secondary_idle_since]
            .into_iter()
            .flatten()
            .map(|idle| idle + PARKED_PROVIDER_GRACE)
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

impl App {
    /// 当前面板和后台工作树中是否有尚未结束的 Agent 操作。
    pub(in crate::app) fn agent_busy_on_quit(&self) -> bool {
        self.agent
            .iter()
            .chain(&self.agent_split.peer)
            .chain(
                self.worktree_agents
                    .values()
                    .flat_map(|context| context.primary.iter().chain(&context.secondary)),
            )
            .any(|panel| {
                panel.has_active_task()
                    || panel
                        .parked_backends
                        .values()
                        .any(|parked| parked.has_active_task())
            })
    }

    /// 让 Agent 审阅锁跟随侧边栏的显示状态。
    ///
    /// 复用编辑器已有的全局只读能力，不向 `winc-editor` 引入 Agent 专属状态。判断的是侧边栏
    /// 实际有没有画出来：关掉 Agent 模块、把 Git 面板放到最大，或窗口窄到放不下时，审阅锁都
    /// 应当解除，否则没有侧边栏的工作区仍会无法编辑。
    pub(in crate::app) fn sync_agent_guard(&mut self) {
        let visible = self.agent_enabled() && self.agent_rects().body.w > 0.0;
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

    pub(in crate::app) fn sync_harness_config(&mut self) {
        if let Ok(mut guard) = self.harness.lock() {
            guard.sync_config(&self.config);
        }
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

    /// 把一个工作树的 Agent 面板停放到窗口内；空闲连接保留一段宽限期后再释放。
    pub(crate) fn park_agent_context(&mut self, root: PathBuf, mut context: WorktreeAgentContext) {
        context.release_expired_idle_provider(Instant::now());
        self.worktree_agents.insert(root, context);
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
            self.agent = Some(panel);
        }
        if self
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

    /// A parked conversation can still own a pending approval in the original window.
    pub(crate) fn retains_agent_session(&self, notice: &AgentNotification) -> bool {
        let contains = |panel: &Panel| {
            std::iter::once(panel)
                .chain(panel.parked_backends.values().map(Box::as_ref))
                .any(|p| {
                    p.backend == notice.backend && p.conversations.contains_key(&notice.session)
                })
        };
        let (primary, secondary) = if self.current_agent_workspace_is(&notice.workspace) {
            (self.agent.as_deref(), self.agent_split.peer.as_deref())
        } else if let Some((_, context)) = self
            .worktree_agents
            .iter()
            .find(|(path, _)| winc_editor::same_folder(path, &notice.workspace))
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
        if self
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
        for context in self.worktree_agents.values_mut() {
            let previous = context.state();
            for panel in context.primary.iter_mut().chain(&mut context.secondary) {
                let Some(provider) = panel.provider.as_mut() else {
                    continue;
                };
                for event in provider.drain() {
                    notices.extend(panel.completion_notice(&event, false));
                    notices.extend(panel.attention_notice(&event, false));
                    if matches!(event, Event::Approval(_) | Event::Elicitation(_)) {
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
                    panel.ingest_event(event, false);
                }
                panel.poll_follow_up();
                panel.limit_transcripts();
            }
            context.release_expired_idle_provider(Instant::now());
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
        for notice in notices {
            let proxy = proxy.clone();
            let (title, open) = match notice.kind {
                AgentNotificationKind::Completed => (
                    t!("agent-notification-completed").to_owned(),
                    t!("agent-notification-open").to_owned(),
                ),
                AgentNotificationKind::Approval => (
                    t!("agent-notification-approval").to_owned(),
                    t!("agent-notification-review").to_owned(),
                ),
                AgentNotificationKind::Input => (
                    t!("agent-notification-input").to_owned(),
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

    fn connect_agent(&mut self) {
        self.persist_agent_preferences();
        let workspace_root = self
            .editor
            .workspace
            .as_ref()
            .map(|workspace| workspace.root.clone());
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
        panel.error = None;
        let shell = self.format.formatter.shell().clone();
        if let Some(proxy) = self.link.proxy.clone() {
            let wake = move || {
                let _ = proxy.send_event(UserEvent::Agent(AgentEvent::Batch));
            };
            let harness_proxy = self.link.proxy.clone();
            let harness_wake: Option<harness::HarnessWake> = harness_proxy.map(|proxy| {
                let cb: harness::HarnessWake = std::sync::Arc::new(move || {
                    let _ = proxy.send_event(UserEvent::Agent(AgentEvent::Batch));
                });
                cb
            });
            panel.set_harness(std::sync::Arc::clone(&self.harness), harness_wake);
            let resolve_path = move || {
                shell.resolve();
                shell.path_now()
            };
            let skip_permissions =
                panel.backend == Backend::Antigravity && panel.antigravity_skip_permissions;
            let connection = panel.backend.connect_with_path(
                root,
                standalone,
                executable,
                resolve_path,
                skip_permissions,
                wake,
            );
            match connection {
                Ok(provider) => {
                    panel.provider = Some(provider);
                    panel.connection = Connection::Connecting;
                    panel.connecting_since = Some(Instant::now());
                    panel.error = None;
                    for session in panel.conversations.values_mut() {
                        session.loaded = false;
                        session.older_request = None;
                    }
                    panel.catalog = Catalog::default();
                }
                Err(_) => panel.error = Some(failure(panel.backend, Failure::Start)),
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
        for context in self.worktree_agents.values_mut() {
            context.release_expired_idle_provider(now);
        }
        self.worktree_agents
            .values()
            .filter_map(WorktreeAgentContext::next_provider_release)
            .min()
    }

    fn agent_pane_timer_tick(&mut self, now: Instant) -> Option<Instant> {
        let animations_on = self.animations_on();
        let (scrollbar_wake, scrollbar_redraw) = {
            let panel = self.agent.as_mut()?;
            if panel.shown {
                panel.scrollbar.tick(now, animations_on)
            } else {
                panel.scrollbar.hide();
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
        let quota_wake = if panel.shown
            && panel.connection == Connection::Ready
            && panel.backend == Backend::Codex
        {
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
            && panel
                .current()
                .is_some_and(|session| session.transcript.process_animating);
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
                    || (panel.tab == Tab::Chat
                        && panel.approval().is_none()
                        && panel.elicitation().is_none()
                        && panel.current().is_some_and(|session| {
                            session.transcript.has_stream_pending()
                                || session.transcript.fade_animating(now)
                                || session.transcript.follow_animating
                                || session.transcript.process_animating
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
        if let Some(panel) = &mut self.agent {
            panel.drain_harness_events();
        }
        if self
            .agent
            .as_ref()
            .is_none_or(|panel| panel.provider.is_none())
        {
            self.restore_agent_usage();
            return;
        }
        let animations_on = self.animations_on();
        let harness_runtime = std::sync::Arc::clone(&self.harness);
        let Some(panel) = &mut self.agent else { return };
        let Some(events) = panel.provider.as_mut().map(|provider| provider.drain()) else {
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
        let mut learn_snapshots = Vec::new();
        for event in events {
            let ended_turn = if let Event::TurnEnded(turn, status) = &event
                && panel.follow_up.as_ref() != Some(&turn.session)
            {
                ended.push(turn.session.clone());
                Some((turn.clone(), *status))
            } else {
                None
            };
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
            if let Some((turn, status)) = ended_turn
                && let Some(conversation) = panel.conversations.get(&turn.session)
                && let Some(snapshot) =
                    harness::collect_session_snapshot(panel.backend, conversation, &turn, status)
            {
                learn_snapshots.push(snapshot);
            }
        }
        let harness_wake = panel.harness_wake.clone();
        for snapshot in learn_snapshots {
            harness::HarnessRuntime::submit_learn(
                &harness_runtime,
                snapshot,
                harness_wake.clone(),
            );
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
        let shown = panel.shown;
        if !shown
            && !panel.any_active()
            && panel.follow_up.is_none()
            && panel.backend == Backend::Codex
        {
            panel.provider = None;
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
        if shown {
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
                panel.show_tab(Tab::History);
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
                    || std::mem::take(&mut panel.worktree_open);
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
                        panel.permissions = mode;
                        self.update_state(move |state| state.agent_permissions = mode);
                    }
                    Hit::ToggleAntigravitySkipPermissions => {
                        panel.antigravity_skip_permissions = !panel.antigravity_skip_permissions;
                        self.connect_agent();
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
                Hit::HistorySearchFocus | Hit::HistoryRenameFocus | Hit::StartRenameSession(_)
            ) {
                panel.clear_history_focus();
            }
            match hit {
                Hit::New => {
                    if self.agent_project_matches() {
                        let panel = self.agent.as_mut().expect("panel in hit area");
                        panel.pending_retry = None;
                        panel.new_conversation(false);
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
                Hit::CopyCode(text) => {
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
                    if let Some(chat) = panel.transcript()
                        && let Some(card) = chat.card_mut(index)
                    {
                        card.expanded = !card.expanded;
                        card.dirty = true;
                        if card.expanded && card.is_command_card() {
                            card.output_follow = true;
                        }
                        if card.item.kind == ItemKind::User {
                            chat.anchor = Some((index, 0.0));
                        }
                    }
                }
                Hit::ToggleMemory(index) => {
                    panel.selection = None;
                    if let Some(chat) = panel.transcript()
                        && let Some(card) = chat.card_mut(index)
                        && !card.memories.is_empty()
                    {
                        card.memories_expanded = !card.memories_expanded;
                        card.dirty = true;
                        chat.anchor = Some((index, 0.0));
                    }
                }
                Hit::ToggleProcess(index) => {
                    panel.selection = None;
                    if let Some(chat) = panel.transcript()
                        && let Some(card) = chat.card_mut(index)
                        && let Some(summary) = card.process_summary
                    {
                        card.process_expanded = Some(!summary.expanded);
                        chat.mark_processes_dirty();
                    }
                }
                Hit::DragTableScrollbar(target, scale) => {
                    self.pointer.drag = Drag::AgentTableScrollbar {
                        target,
                        last_x: x,
                        scale,
                    };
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
                Hit::HistoryRenameFocus => {
                    self.focus = Focus::Agent;
                    self.click_field(x, y);
                }
                Hit::StartRenameSession(id) => {
                    panel.start_rename_session(id);
                    self.focus = Focus::Agent;
                }
                Hit::ArchiveSession(id) => {
                    if panel.pending(&id) {
                        self.flash(t!("agent-archive-busy"));
                    } else {
                        panel.archive_session(id);
                    }
                }
                Hit::ForkSession(id) => {
                    panel.fork_session(id);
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
                Hit::CloseWorkspace(path) => self.close_workspace(&path),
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
                Hit::Show(tab) => panel.show_tab(if panel.tab == tab { Tab::Chat } else { tab }),
                Hit::ChooseSession(id) => {
                    panel.pending_retry = None;
                    panel.choose(id);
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
        } else if let Some((card, point, words, paragraphs, section_len)) = panel
            .text_hits
            .iter()
            .find(|hit| hit.rect.contains(x, y))
            .map(|hit| {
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
            if !panel.preferences_dirty {
                panel.apply_saved_preferences(state);
            }
            for parked in panel.parked_backends.values_mut() {
                if !parked.preferences_dirty {
                    parked.apply_saved_preferences(state);
                }
            }
        };
        for panel in self.agent.iter_mut().chain(&mut self.agent_split.peer) {
            sync_panel(panel, &self.state);
        }
    }

    pub(in crate::app) fn persist_agent_preferences(&mut self) {
        let mut updates = Vec::new();
        let collect =
            |panel: &mut Panel, updates: &mut Vec<(String, winc_config::AgentPreferences)>| {
                if std::mem::take(&mut panel.preferences_dirty) {
                    updates.push((
                        panel.backend.key().to_owned(),
                        panel.saved_preferences.clone(),
                    ));
                }
                for parked in panel.parked_backends.values_mut() {
                    if std::mem::take(&mut parked.preferences_dirty) {
                        updates.push((
                            parked.backend.key().to_owned(),
                            parked.saved_preferences.clone(),
                        ));
                    }
                }
            };
        if let Some(panel) = &mut self.agent {
            collect(panel, &mut updates);
        }
        if updates.is_empty() {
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
        if panel.backend_switch_blocked() {
            return;
        }

        let mut parked = std::mem::take(&mut panel.parked_backends);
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
        next.workspace_root = panel.workspace_root.clone();
        next.git_repo = panel.git_repo.clone();
        next.selected_worktree = panel.selected_worktree.clone();
        next.worktrees = panel.worktrees.clone();
        next.worktree_creating = panel.worktree_creating;
        next.worktree_open = false;
        next.show_tab(Tab::Chat);
        panel.show_tab(Tab::Chat);
        let mut old = std::mem::replace(panel, next);
        old.clear_render_caches();
        old.limit_transcripts();
        parked.insert(old.backend, old);
        panel.parked_backends = parked;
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
                let home = winc_editor::wsl::home_dir(main);
                let dir = winc_editor::git::worktree_dir(
                    main,
                    worktree_root.as_deref(),
                    home.as_deref(),
                    &branch,
                );
                let target = winc_editor::host::arg(&repo, &dir);
                git.operate(
                    &repo,
                    &[
                        "worktree",
                        "add",
                        "-b",
                        &branch,
                        "--end-of-options",
                        &target,
                    ],
                )?;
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

/// 当前时间的 Unix 秒数，用于判断 token 用量条目的新旧。
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}
