//! Window-side coordinator for Personal Harness recall, context injection,
//! session snapshot collection, sensitive pre-filtering, and async learning.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use winc_agent::harness::{
    CliHarnessConfig, CliHarnessProvider, HarnessError, HarnessProvider, HarnessStats, LearnQueue,
    LearnResult, PendingLearnJob, RecallRequest, RecallResult, SessionSnapshot, check_sensitive,
    filter_recall_result_with_seen, format_memory_context, truncate_chars, unix_now_secs,
};
use winc_agent::{Backend, Command, ItemKind, TurnKey, TurnStatus};

use super::*;

/// Maximum characters copied from a user or assistant message into a `SessionSnapshot`.
const MAX_SNAPSHOT_TEXT_CHARS: usize = 1_200;
/// Maximum tool summary lines captured from one completed turn.
const MAX_TOOL_LINES: usize = 24;

/// Callback invoked from background Harness threads to wake the window event loop.
pub(crate) type HarnessWake = Arc<dyn Fn() + Send + Sync>;

/// Snapshot of Winc's Harness configuration flags and budgets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HarnessSettings {
    pub(crate) enabled: bool,
    pub(crate) general_enabled: bool,
    pub(crate) personal_enabled: bool,
    pub(crate) recall_enabled: bool,
    pub(crate) learn_enabled: bool,
    pub(crate) learn_async: bool,
    pub(crate) max_memories: usize,
    pub(crate) max_tokens: usize,
    pub(crate) timeout_ms: u64,
}

impl Default for HarnessSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            general_enabled: true,
            personal_enabled: true,
            recall_enabled: true,
            learn_enabled: true,
            learn_async: true,
            max_memories: winc_config::Config::HARNESS_MAX_MEMORIES,
            max_tokens: winc_config::Config::HARNESS_MAX_TOKENS,
            timeout_ms: winc_config::Config::HARNESS_TIMEOUT_MS,
        }
    }
}

impl HarnessSettings {
    pub(crate) fn from_config(config: &winc_config::Config) -> Self {
        Self {
            enabled: config.harness_enabled(),
            general_enabled: config.harness_general_enabled(),
            personal_enabled: config.harness_personal_enabled(),
            recall_enabled: config.harness_recall_enabled(),
            learn_enabled: config.harness_learn_enabled(),
            learn_async: config.harness_learn_async(),
            max_memories: config.harness_max_memories(),
            max_tokens: config.harness_max_tokens(),
            timeout_ms: config.harness_timeout_ms(),
        }
    }

    pub(crate) fn recall_active(&self) -> bool {
        self.enabled && self.recall_enabled && (self.general_enabled || self.personal_enabled)
    }

    pub(crate) fn learn_active(&self) -> bool {
        self.enabled && self.learn_enabled
    }

    pub(crate) fn to_recall_request(
        &self,
        query: String,
        session_id: Option<String>,
    ) -> RecallRequest {
        RecallRequest {
            query,
            session_id,
            max_memories: self.max_memories,
            max_tokens: self.max_tokens,
            timeout_ms: self.timeout_ms,
            general_enabled: self.general_enabled,
            personal_enabled: self.personal_enabled,
        }
    }
}

/// Shared runtime coordinating recall/learn across all Agent panes and backends.
pub(crate) struct HarnessRuntime {
    pub(crate) provider: Arc<dyn HarnessProvider>,
    pub(crate) settings: HarnessSettings,
    pub(crate) stats: HarnessStats,
    pub(crate) learn_queue: LearnQueue,
    injected_by_session: HashMap<String, HashSet<String>>,
    recall_done: VecDeque<(u64, Result<RecallResult, HarnessError>, u64)>,
    learn_done: VecDeque<(PendingLearnJob, Result<LearnResult, HarnessError>)>,
}

impl HarnessRuntime {
    /// Creates a runtime backed by the `personal-harness` CLI adapter and disk-persisted queue.
    pub(crate) fn from_config(config: &winc_config::Config) -> Arc<Mutex<Self>> {
        let provider = Arc::new(CliHarnessProvider::new(CliHarnessConfig::from_winc_config(
            config,
        )));
        let queue_path = default_learn_queue_path();
        let learn_queue = match queue_path {
            Some(path) => LearnQueue::load(path),
            None => LearnQueue::new(None),
        };
        let queue_len = learn_queue.len();
        let stats = HarnessStats {
            learn_queue_len: queue_len,
            ..HarnessStats::default()
        };
        Arc::new(Mutex::new(Self {
            provider,
            settings: HarnessSettings::from_config(config),
            stats,
            learn_queue,
            injected_by_session: HashMap::new(),
            recall_done: VecDeque::new(),
            learn_done: VecDeque::new(),
        }))
    }

    /// Creates a runtime with a custom provider (used by integration and unit tests).
    #[cfg(test)]
    pub(crate) fn with_provider(
        provider: Arc<dyn HarnessProvider>,
        settings: HarnessSettings,
        queue_path: Option<PathBuf>,
    ) -> Arc<Mutex<Self>> {
        let learn_queue = match queue_path {
            Some(path) => LearnQueue::load(path),
            None => LearnQueue::new(None),
        };
        let queue_len = learn_queue.len();
        let stats = HarnessStats {
            learn_queue_len: queue_len,
            ..HarnessStats::default()
        };
        Arc::new(Mutex::new(Self {
            provider,
            settings,
            stats,
            learn_queue,
            injected_by_session: HashMap::new(),
            recall_done: VecDeque::new(),
            learn_done: VecDeque::new(),
        }))
    }

    pub(crate) fn sync_config(&mut self, config: &winc_config::Config) {
        self.settings = HarnessSettings::from_config(config);
        self.provider = Arc::new(CliHarnessProvider::new(CliHarnessConfig::from_winc_config(
            config,
        )));
    }

    pub(crate) fn seen_for_session(&self, session_key: &str) -> HashSet<String> {
        self.injected_by_session
            .get(session_key)
            .cloned()
            .unwrap_or_default()
    }

    pub(crate) fn record_injected(
        &mut self,
        session_key: &str,
        ids: impl IntoIterator<Item = String>,
    ) {
        let entry = self
            .injected_by_session
            .entry(session_key.to_owned())
            .or_default();
        entry.extend(ids);
    }

    pub(crate) fn persist_queue(&self) {
        let _ = self.learn_queue.save();
    }

    /// Dispatches a recall request on a background thread so UI input never blocks.
    pub(crate) fn dispatch_recall(
        runtime: Arc<Mutex<Self>>,
        token: u64,
        request: RecallRequest,
        wake: Option<HarnessWake>,
    ) {
        let provider = {
            let Ok(guard) = runtime.lock() else {
                return;
            };
            Arc::clone(&guard.provider)
        };
        std::thread::Builder::new()
            .name("winc-harness-recall".into())
            .spawn(move || {
                let start = Instant::now();
                let result = provider.recall(&request);
                let elapsed = start.elapsed().as_millis() as u64;
                if let Ok(mut guard) = runtime.lock() {
                    guard.recall_done.push_back((token, result, elapsed));
                }
                if let Some(wake) = wake {
                    wake();
                }
            })
            .ok();
    }

    /// Takes a completed recall result matching `token` if ready.
    pub(crate) fn take_recall(
        &mut self,
        token: u64,
    ) -> Option<(Result<RecallResult, HarnessError>, u64)> {
        let pos = self
            .recall_done
            .iter()
            .position(|(id, _, _)| *id == token)?;
        let (_, res, elapsed) = self.recall_done.remove(pos)?;
        Some((res, elapsed))
    }

    /// Validates privacy, deduplicates, enqueues, and triggers learning for a completed turn.
    ///
    /// Returns `true` if the snapshot was accepted into the learn queue.
    pub(crate) fn submit_learn(
        runtime: &Arc<Mutex<Self>>,
        snapshot: SessionSnapshot,
        wake: Option<HarnessWake>,
    ) -> bool {
        let (learn_async, enabled) = {
            let Ok(mut guard) = runtime.lock() else {
                return false;
            };
            if !guard.settings.learn_active() {
                return false;
            }
            // Fail-closed sensitive check BEFORE enqueueing or calling provider.learn().
            if snapshot.is_enterprise || check_sensitive(&snapshot).is_err() {
                guard.stats.learn_blocked_privacy =
                    guard.stats.learn_blocked_privacy.saturating_add(1);
                return false;
            }
            if !guard.learn_queue.enqueue(snapshot) {
                return false;
            }
            guard.stats.learn_queue_len = guard.learn_queue.len();
            let _ = guard.learn_queue.save();
            (guard.settings.learn_async, true)
        };
        if !enabled {
            return false;
        }
        Self::dispatch_ready_learn(Arc::clone(runtime), learn_async, wake);
        true
    }

    /// Pops and runs any ready learn job (either on a background thread or synchronously).
    pub(crate) fn dispatch_ready_learn(
        runtime: Arc<Mutex<Self>>,
        run_async: bool,
        wake: Option<HarnessWake>,
    ) {
        let now = unix_now_secs();
        let (job, provider) = {
            let Ok(mut guard) = runtime.lock() else {
                return;
            };
            if !guard.settings.learn_active() {
                return;
            }
            let Some(job) = guard.learn_queue.take_ready(now) else {
                return;
            };
            guard.stats.learn_queue_len = guard.learn_queue.len();
            (job, Arc::clone(&guard.provider))
        };
        if run_async {
            std::thread::Builder::new()
                .name("winc-harness-learn".into())
                .spawn(move || {
                    let result = provider.learn(&job.snapshot);
                    if let Ok(mut guard) = runtime.lock() {
                        guard.learn_done.push_back((job, result));
                    }
                    if let Some(wake) = wake {
                        wake();
                    }
                })
                .ok();
        } else {
            let result = provider.learn(&job.snapshot);
            if let Ok(mut guard) = runtime.lock() {
                guard.learn_done.push_back((job, result));
                guard.drain_learn_done();
            }
        }
    }

    /// Processes finished learn worker results, persists queue state, and updates stats.
    pub(crate) fn drain_learn_done(&mut self) {
        let now = unix_now_secs();
        let mut changed = false;
        while let Some((job, result)) = self.learn_done.pop_front() {
            changed = true;
            match result {
                Ok(_) => {
                    self.learn_queue.mark_succeeded(&job.snapshot.session_id);
                    self.stats.learn_success_count =
                        self.stats.learn_success_count.saturating_add(1);
                }
                Err(error) => {
                    if matches!(error, HarnessError::PrivacyBlocked(_)) {
                        self.stats.learn_blocked_privacy =
                            self.stats.learn_blocked_privacy.saturating_add(1);
                    } else {
                        self.stats.learn_failure_count =
                            self.stats.learn_failure_count.saturating_add(1);
                    }
                    self.learn_queue.mark_failed(job, &error, now);
                }
            }
        }
        if changed {
            self.stats.learn_queue_len = self.learn_queue.len();
            let _ = self.learn_queue.save();
        }
    }

    /// Safe one-line summary labels for display in the Agent sidebar without leaking secrets.
    pub(crate) fn status_summary(&self) -> (String, String, String) {
        let enabled = if self.settings.enabled {
            t!("agent-harness-enabled").to_owned()
        } else {
            t!("agent-harness-disabled").to_owned()
        };
        let recall = if self.stats.last_recall_injected > 0 {
            t!(
                "agent-harness-recall-injected",
                count = self.stats.last_recall_injected
            )
        } else if self.stats.last_recall_fallback.is_some() {
            t!("agent-harness-recall-fallback").to_owned()
        } else {
            t!("agent-harness-recall-none").to_owned()
        };
        let learn = if !self.settings.learn_active() {
            t!("agent-harness-learn-disabled").to_owned()
        } else if self.stats.learn_queue_len > 0 {
            t!(
                "agent-harness-learn-queued",
                count = self.stats.learn_queue_len
            )
        } else {
            t!("agent-harness-learn-enabled").to_owned()
        };
        (enabled, recall, learn)
    }
}

impl Drop for HarnessRuntime {
    fn drop(&mut self) {
        self.persist_queue();
    }
}

/// Pending send awaiting an asynchronous Harness recall result.
pub(super) struct PendingRecall {
    pub(super) session_id: String,
    pub(super) session_key: String,
    pub(super) request: RecallRequest,
    pub(super) command: Command,
    pub(super) submission: Submission,
    pub(super) queue_index: Option<usize>,
}

/// Default persistence location for the unfinished Learn queue.
pub(crate) fn default_learn_queue_path() -> Option<PathBuf> {
    winc_config::state_path().map(|path| path.with_file_name("harness_learn_queue.json"))
}

/// Stable session key scoped by backend so Codex/Claude/OpenCode never collide.
pub(crate) fn harness_session_key(backend: Backend, session_id: &str) -> String {
    format!("{}:{session_id}", backend.key())
}

/// Stable session key scoped by backend and optional Bot memory scope (e.g. `bot:bot-1`).
pub(crate) fn harness_session_key_scoped(
    backend: Backend,
    scope: Option<&str>,
    session_id: &str,
) -> String {
    match scope.map(str::trim).filter(|s| !s.is_empty()) {
        Some(scope) => format!("{}:{scope}:{session_id}", backend.key()),
        None => harness_session_key(backend, session_id),
    }
}

/// Returns true when the prompt is a local slash command that should bypass Recall.
pub(crate) fn is_slash_command(text: &str) -> bool {
    text.trim_start().starts_with('/')
}

/// Extracts a concise [`SessionSnapshot`] scoped by optional Bot memory scope.
pub(crate) fn collect_session_snapshot_scoped(
    backend: Backend,
    memory_scope: Option<&str>,
    conversation: &Conversation,
    turn: &TurnKey,
    status: TurnStatus,
) -> Option<SessionSnapshot> {
    let mut user_inputs = Vec::new();
    let mut user_corrections = Vec::new();
    let mut final_result = None;
    let mut tool_summaries = Vec::new();
    let mut saw_assistant_in_session = false;

    for card in &conversation.transcript.cards {
        if card.turn == *turn {
            match card.item.kind {
                ItemKind::User => {
                    let text = truncate_chars(card.item.text.trim(), MAX_SNAPSHOT_TEXT_CHARS);
                    if !text.is_empty() {
                        if saw_assistant_in_session {
                            user_corrections.push(text);
                        } else {
                            user_inputs.push(text);
                        }
                    }
                }
                ItemKind::Message => {
                    let text = truncate_chars(card.item.text.trim(), MAX_SNAPSHOT_TEXT_CHARS);
                    if !text.is_empty() {
                        saw_assistant_in_session = true;
                        final_result = Some(text);
                    }
                }
                ItemKind::Command
                | ItemKind::Read
                | ItemKind::Search
                | ItemKind::Test
                | ItemKind::Subagent
                | ItemKind::FileChange
                | ItemKind::Tool => {
                    if tool_summaries.len() < MAX_TOOL_LINES {
                        let kind = match card.item.kind {
                            ItemKind::Command => "command",
                            ItemKind::Read => "read",
                            ItemKind::Search => "search",
                            ItemKind::Test => "test",
                            ItemKind::Subagent => "subagent",
                            ItemKind::FileChange => "file_change",
                            _ => "tool",
                        };
                        let label = truncate_chars(card.item.text.trim(), 120);
                        let exit = card
                            .item
                            .exit_code
                            .map(|code| format!(", exit {code}"))
                            .unwrap_or_default();
                        let state = if card.item.status.trim().is_empty() {
                            "done"
                        } else {
                            card.item.status.trim()
                        };
                        tool_summaries.push(format!("{kind}: {label} ({state}{exit})"));
                    }
                }
                ItemKind::Commentary | ItemKind::Plan | ItemKind::Compaction | ItemKind::Error => {}
            }
        } else if card.item.kind == ItemKind::Message {
            saw_assistant_in_session = true;
        }
    }

    if user_inputs.is_empty() && user_corrections.is_empty() && final_result.is_none() {
        return None;
    }

    Some(SessionSnapshot {
        session_id: harness_session_key_scoped(backend, memory_scope, &turn.session),
        agent: backend.key().to_owned(),
        user_inputs,
        user_corrections,
        final_result,
        tool_summaries,
        status,
        is_enterprise: false,
    })
}

impl Panel {
    /// Attaches the shared Personal Harness runtime and wakeup callback to this panel.
    pub(crate) fn set_harness(
        &mut self,
        runtime: Arc<Mutex<HarnessRuntime>>,
        wake: Option<HarnessWake>,
    ) {
        self.harness = Some(runtime);
        self.harness_wake = wake;
    }

    /// Processes any completed asynchronous Recall and Learn results.
    pub(crate) fn drain_harness_events(&mut self) {
        let Some(runtime) = self.harness.clone() else {
            return;
        };
        let tokens: Vec<u64> = self.pending_recalls.keys().copied().collect();
        let mut ready = Vec::new();
        if let Ok(mut guard) = runtime.lock() {
            for token in tokens {
                if let Some(outcome) = guard.take_recall(token) {
                    ready.push((token, outcome));
                }
            }
            guard.drain_learn_done();
        }
        for (token, (result, latency_ms)) in ready {
            let Some(mut pending) = self.pending_recalls.remove(&token) else {
                continue;
            };
            if let Some(session) = self.conversations.get_mut(&pending.session_id)
                && session.pending_recall == Some(token)
            {
                session.pending_recall = None;
            }
            let (framed_context, injected_memories) = if let Ok(mut guard) = runtime.lock() {
                match result {
                    Ok(mut recalled) => {
                        recalled.latency_ms = latency_ms;
                        let seen = guard.seen_for_session(&pending.session_key);
                        filter_recall_result_with_seen(&mut recalled, &pending.request, &seen);
                        guard.stats.record_recall(&recalled);
                        let ids: Vec<String> =
                            recalled.memories.iter().map(|m| m.id.clone()).collect();
                        if !ids.is_empty() {
                            guard.record_injected(&pending.session_key, ids);
                        }
                        let framed = format_memory_context(&recalled.formatted);
                        let memories = if framed.is_some() {
                            recalled.memories
                        } else {
                            Vec::new()
                        };
                        (framed, memories)
                    }
                    Err(error) => {
                        guard.stats.record_recall_error(&error, latency_ms);
                        (None, Vec::new())
                    }
                }
            } else {
                (None, Vec::new())
            };
            if let Some(session) = self.conversations.get_mut(&pending.session_id) {
                session.pending_memories = injected_memories;
            }
            if let Command::Send { context, .. } = &mut pending.command {
                *context = super::panel::merge_prompt_context(context.take(), framed_context);
            }
            self.finish_send_message(
                &pending.session_id,
                pending.command,
                pending.submission,
                pending.queue_index,
            );
        }
        // Retry any Learn jobs whose backoff window has elapsed.
        let wake = self.harness_wake.clone();
        let run_async = runtime
            .lock()
            .ok()
            .is_some_and(|guard| guard.settings.learn_async);
        HarnessRuntime::dispatch_ready_learn(runtime, run_async, wake);
    }

    pub(super) fn try_dispatch_recall(
        &mut self,
        session_id: &str,
        raw_user_text: &str,
        command: Command,
        submission: Submission,
        queue_index: Option<usize>,
    ) -> Option<(Command, Submission)> {
        if !self.memory_enabled {
            return Some((command, submission));
        }
        let Some(runtime) = self.harness.clone() else {
            return Some((command, submission));
        };
        if is_slash_command(raw_user_text) || raw_user_text.trim().is_empty() {
            return Some((command, submission));
        }
        let session_key = harness_session_key_scoped(
            self.backend,
            self.memory_scope.as_deref(),
            session_id,
        );
        let request = {
            let Ok(guard) = runtime.lock() else {
                return Some((command, submission));
            };
            if !guard.settings.recall_active() {
                return Some((command, submission));
            }
            guard
                .settings
                .to_recall_request(raw_user_text.trim().to_owned(), Some(session_key.clone()))
        };
        let token = self.next_recall_token;
        self.next_recall_token = self.next_recall_token.saturating_add(1);
        if let Some(session) = self.conversations.get_mut(session_id) {
            session.pending_recall = Some(token);
        }
        self.pending_recalls.insert(
            token,
            PendingRecall {
                session_id: session_id.to_owned(),
                session_key,
                request: request.clone(),
                command,
                submission,
                queue_index,
            },
        );
        HarnessRuntime::dispatch_recall(runtime, token, request, self.harness_wake.clone());
        None
    }
}
