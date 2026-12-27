//! 跨工作树共享后端常驻进程池。
//!
//! 按 `(Backend, root, skip_permissions, executable)` 复用同一个常驻子进程，
//! 不同工作区（如 Bot Home 与普通 worktree）拥有彼此隔离的常驻进程；
//! 请求级 `cwd` 通过 `WireClient::command_in` 按工作树隔离，
//! 事件按 `wire_id` / `session_id` / `approval_id` / `elicitation_id` 精确路由回所属句柄。
//! 当所有客户端都断开连接且空闲超过 30 分钟时，自动回收子进程；
//! 子进程崩溃或配置键变更时自动剔除并重建。

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::codex::{
    BATCH_INTERVAL, MAX_PENDING, PathResolver, ProcessGuard, Shutdown, init_wire_client,
    spawn_wire_backend,
};
use crate::{
    AgentProvider, Backend, Capabilities, Command, Event, Failure, MAX_PROMPT, SubmitError,
};

/// 所有句柄均已卸载后，共享后端子进程继续保活的空闲时长（30 分钟）。
pub(crate) const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct PoolKey {
    backend: Backend,
    root: PathBuf,
    skip_permissions: bool,
    executable: Option<PathBuf>,
}

struct WakeCb(Mutex<Box<dyn Fn() + Send>>);

impl WakeCb {
    fn new(wake: impl Fn() + Send + 'static) -> Arc<Self> {
        Arc::new(Self(Mutex::new(Box::new(wake))))
    }

    fn call(&self) {
        if let Ok(guard) = self.0.lock() {
            guard();
        }
    }
}

struct AttachedClient {
    events_tx: SyncSender<Vec<Event>>,
    wake: Arc<WakeCb>,
    wake_pending: Arc<AtomicBool>,
}

impl AttachedClient {
    fn publish(&self, events: Vec<Event>) -> bool {
        if events.is_empty() {
            return true;
        }
        match self.events_tx.try_send(events) {
            Ok(()) => {}
            Err(TrySendError::Full(events)) => {
                if self.events_tx.send(events).is_err() {
                    return false;
                }
            }
            Err(TrySendError::Disconnected(_)) => return false,
        }
        if !self.wake_pending.swap(true, Ordering::AcqRel) {
            self.wake.call();
        }
        true
    }
}

enum SharedMsg {
    Attach {
        client_id: u64,
        client: AttachedClient,
    },
    Detach {
        client_id: u64,
    },
    Job {
        client_id: u64,
        local_id: u64,
        root: PathBuf,
        command: Command,
        job_count: Arc<AtomicUsize>,
    },
    Wire(Result<Value, Failure>),
}

struct PoolEntry {
    generation: u64,
    inbox: SyncSender<SharedMsg>,
}

static POOL: OnceLock<Mutex<HashMap<PoolKey, PoolEntry>>> = OnceLock::new();
static NEXT_CLIENT_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

fn pool() -> &'static Mutex<HashMap<PoolKey, PoolEntry>> {
    POOL.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn connect_pooled(
    backend: Backend,
    root: PathBuf,
    executable: Option<PathBuf>,
    resolve_path: Option<PathResolver>,
    skip_permissions: bool,
    wake: impl Fn() + Send + 'static,
) -> io::Result<Box<dyn AgentProvider>> {
    let key = PoolKey {
        backend,
        root: std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone()),
        skip_permissions,
        executable: executable.clone(),
    };
    let client_id = NEXT_CLIENT_ID.fetch_add(1, Ordering::Relaxed);
    let (events_tx, events_rx) = mpsc::sync_channel(32);
    let wake_pending = Arc::new(AtomicBool::new(false));
    let wake_cb = WakeCb::new(wake);
    let attach = SharedMsg::Attach {
        client_id,
        client: AttachedClient {
            events_tx,
            wake: wake_cb,
            wake_pending: Arc::clone(&wake_pending),
        },
    };

    let inbox = {
        let mut guard = pool().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get(&key) {
            match entry.inbox.try_send(attach) {
                Ok(()) => entry.inbox.clone(),
                Err(TrySendError::Full(attach)) | Err(TrySendError::Disconnected(attach)) => {
                    guard.remove(&key);
                    spawn_pool_entry(
                        &mut guard,
                        key,
                        root.clone(),
                        executable,
                        resolve_path,
                        skip_permissions,
                        attach,
                    )?
                }
            }
        } else {
            spawn_pool_entry(
                &mut guard,
                key,
                root.clone(),
                executable,
                resolve_path,
                skip_permissions,
                attach,
            )?
        }
    };

    Ok(Box::new(PooledHandle {
        client_id,
        root,
        inbox,
        job_count: Arc::new(AtomicUsize::new(0)),
        events: Some(events_rx),
        wake_pending,
        next_id: 2,
    }))
}

fn spawn_pool_entry(
    guard: &mut HashMap<PoolKey, PoolEntry>,
    key: PoolKey,
    initial_root: PathBuf,
    executable: Option<PathBuf>,
    resolve_path: Option<PathResolver>,
    skip_permissions: bool,
    initial_attach: SharedMsg,
) -> io::Result<SyncSender<SharedMsg>> {
    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
    let (inbox_tx, inbox_rx) = mpsc::sync_channel(128);
    let wire_inbox = inbox_tx.clone();
    inbox_tx
        .try_send(initial_attach)
        .map_err(|_| io::Error::other("failed to queue initial pool attach"))?;
    let entry_key = key.clone();
    thread::Builder::new()
        .name(format!("winc-pool-{}", key.backend.key()))
        .spawn(move || {
            run_pool_supervisor(
                entry_key,
                generation,
                initial_root,
                executable,
                resolve_path,
                skip_permissions,
                inbox_rx,
                wire_inbox,
                POOL_IDLE_TIMEOUT,
            );
        })?;
    guard.insert(
        key,
        PoolEntry {
            generation,
            inbox: inbox_tx.clone(),
        },
    );
    Ok(inbox_tx)
}

#[allow(clippy::too_many_arguments)]
fn run_pool_supervisor(
    key: PoolKey,
    generation: u64,
    initial_root: PathBuf,
    executable: Option<PathBuf>,
    resolve_path: Option<PathResolver>,
    skip_permissions: bool,
    inbox: Receiver<SharedMsg>,
    wire_inbox: SyncSender<SharedMsg>,
    idle_timeout: Duration,
) {
    let shutdown = Arc::new(Shutdown::default());
    let mut clients: HashMap<u64, AttachedClient> = HashMap::new();
    let mut router = EventRouter::default();
    let mut idle_since: Option<Instant> = None;
    let mut next_wire_id: u64 = 2;

    // 先收下初始 Attach，确保任何启动失败都能立即通知到等待中的工作树。
    while let Ok(msg) = inbox.try_recv() {
        match msg {
            SharedMsg::Attach { client_id, client } => {
                clients.insert(client_id, client);
                idle_since = None;
            }
            SharedMsg::Detach { client_id } => {
                clients.remove(&client_id);
                if clients.is_empty() {
                    idle_since = Some(Instant::now());
                }
            }
            SharedMsg::Job {
                client_id,
                local_id,
                job_count,
                ..
            } => {
                job_count.fetch_sub(1, Ordering::AcqRel);
                if let Some(c) = clients.get(&client_id) {
                    let _ = c.publish(vec![Event::RequestFailed(
                        local_id,
                        Failure::Rejected(-32000),
                    )]);
                }
            }
            SharedMsg::Wire(_) => {}
        }
    }

    let wire_sender = wire_inbox.clone();
    let spawned = spawn_wire_backend(
        key.backend,
        &initial_root,
        false,
        executable,
        resolve_path,
        skip_permissions,
        &shutdown,
        move |wire_msg| {
            let _ = wire_sender.send(SharedMsg::Wire(wire_msg));
        },
    );
    let (raw_child, wire_out, workers, resolved_root) = match spawned {
        Ok(parts) => parts,
        Err(failure) => {
            remove_pool_entry_if_current(&key, generation);
            for client in clients.into_values() {
                let _ = client.publish(vec![Event::Disconnected(failure.clone())]);
            }
            return;
        }
    };
    let child = ProcessGuard::new(raw_child, &shutdown);

    let result: Result<(), Failure> = (|| {
        let mut client =
            init_wire_client(key.backend, resolved_root.clone(), skip_permissions, &wire_out)?;
        loop {
            let mut raw_events = Vec::new();
            let mut failure = None;
            let mut first = match inbox.recv_timeout(Duration::from_millis(250)) {
                Ok(msg) => Some(msg),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            };
            if first.is_some() {
                let deadline = Instant::now() + BATCH_INTERVAL;
                for _ in 0..96 {
                    let msg = if let Some(msg) = first.take() {
                        msg
                    } else if raw_events.iter().any(|e| !matches!(e, Event::Delta(..))) {
                        match inbox.try_recv() {
                            Ok(msg) => msg,
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Disconnected) => return Ok(()),
                        }
                    } else {
                        match inbox.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                        {
                            Ok(msg) => msg,
                            Err(mpsc::RecvTimeoutError::Timeout) => break,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                        }
                    };
                    match msg {
                        SharedMsg::Attach {
                            client_id,
                            client: attached,
                        } => {
                            let replay = router.replay_handshake();
                            if !replay.is_empty() && !attached.publish(replay) {
                                continue;
                            }
                            clients.insert(client_id, attached);
                            idle_since = None;
                        }
                        SharedMsg::Detach { client_id } => {
                            clients.remove(&client_id);
                            router.detach(client_id);
                            if clients.is_empty() {
                                idle_since = Some(Instant::now());
                            }
                        }
                        SharedMsg::Job {
                            client_id,
                            local_id,
                            root,
                            command,
                            job_count,
                        } => {
                            job_count.fetch_sub(1, Ordering::AcqRel);
                            if !clients.contains_key(&client_id) {
                                continue;
                            }
                            if client.ready() {
                                let wire_id = next_wire_id;
                                next_wire_id += 1;
                                router.register_wire(wire_id, client_id, local_id);
                                let req_root =
                                    winc_config::files::canonicalize(&root).unwrap_or(root);
                                client.command_in(wire_id, command, &req_root, &mut raw_events)?;
                            } else {
                                let target = clients.get(&client_id);
                                if let Some(target) = target {
                                    let _ = target.publish(vec![Event::RequestFailed(
                                        local_id,
                                        Failure::Rejected(-32000),
                                    )]);
                                }
                            }
                        }
                        SharedMsg::Wire(Ok(value)) => client.receive(value, &mut raw_events)?,
                        SharedMsg::Wire(Err(error)) => {
                            failure = Some(error);
                            break;
                        }
                    }
                    if Instant::now() >= deadline {
                        break;
                    }
                }
            }
            client.expire(&mut raw_events)?;
            if !raw_events.is_empty() {
                dispatch_events(&mut router, &mut clients, raw_events, &mut idle_since);
            }
            if let Some(error) = failure {
                return Err(error);
            }
            if clients.is_empty() && idle_since.is_some_and(|since| since.elapsed() >= idle_timeout)
            {
                let mut guard = pool().lock().unwrap_or_else(|e| e.into_inner());
                let mut reattached = false;
                while let Ok(msg) = inbox.try_recv() {
                    if let SharedMsg::Attach {
                        client_id,
                        client: attached,
                    } = msg
                    {
                        let replay = router.replay_handshake();
                        if replay.is_empty() || attached.publish(replay) {
                            clients.insert(client_id, attached);
                            idle_since = None;
                            reattached = true;
                        }
                    }
                }
                if !reattached {
                    if guard.get(&key).is_some_and(|e| e.generation == generation) {
                        guard.remove(&key);
                    }
                    return Ok(());
                }
            }
        }
    })();

    remove_pool_entry_if_current(&key, generation);
    drop(child);
    drop(wire_out);
    drop(inbox);
    for worker in workers {
        if cfg!(any(unix, windows)) || worker.is_finished() {
            let _ = worker.join();
        }
    }
    if let Err(failure) = result {
        for client in clients.into_values() {
            let _ = client.publish(vec![Event::Disconnected(failure.clone())]);
        }
    }
}

fn remove_pool_entry_if_current(key: &PoolKey, generation: u64) {
    let mut guard = pool().lock().unwrap_or_else(|e| e.into_inner());
    if guard.get(key).is_some_and(|e| e.generation == generation) {
        guard.remove(key);
    }
}

fn dispatch_events(
    router: &mut EventRouter,
    clients: &mut HashMap<u64, AttachedClient>,
    events: Vec<Event>,
    idle_since: &mut Option<Instant>,
) {
    let mut buckets: HashMap<u64, Vec<Event>> = HashMap::new();
    let active_ids: Vec<u64> = clients.keys().copied().collect();
    for event in events {
        for (target_id, mapped) in router.route(event, &active_ids) {
            buckets.entry(target_id).or_default().push(mapped);
        }
    }
    let mut dead = Vec::new();
    for (client_id, batch) in buckets {
        if let Some(client) = clients.get(&client_id)
            && !client.publish(batch)
        {
            dead.push(client_id);
        }
    }
    for id in dead {
        clients.remove(&id);
        router.detach(id);
    }
    if clients.is_empty() && idle_since.is_none() {
        *idle_since = Some(Instant::now());
    }
}

/// 跨工作树事件与请求 ID 路由器（纯内存逻辑，便于独立单元测试）。
#[derive(Default)]
struct EventRouter {
    wire_requests: HashMap<u64, (u64, u64)>,
    session_owners: HashMap<String, u64>,
    approval_owners: HashMap<u64, u64>,
    elicitation_owners: HashMap<u64, u64>,
    cached_image_input: Option<bool>,
    cached_capabilities: Option<Capabilities>,
    cached_ready: Option<bool>,
    cached_account_tier: Option<Option<String>>,
}

impl EventRouter {
    fn register_wire(&mut self, wire_id: u64, client_id: u64, local_id: u64) {
        self.wire_requests.insert(wire_id, (client_id, local_id));
    }

    fn detach(&mut self, client_id: u64) {
        self.wire_requests
            .retain(|_, (owner, _)| *owner != client_id);
        self.session_owners.retain(|_, owner| *owner != client_id);
        self.approval_owners.retain(|_, owner| *owner != client_id);
        self.elicitation_owners
            .retain(|_, owner| *owner != client_id);
    }

    fn replay_handshake(&self) -> Vec<Event> {
        let mut events = Vec::new();
        if let Some(images) = self.cached_image_input {
            events.push(Event::ImageInput(images));
        }
        if let Some(caps) = self.cached_capabilities {
            events.push(Event::Capabilities(caps));
        }
        if let Some(tier) = self.cached_account_tier.clone() {
            events.push(Event::AccountTier(tier));
        }
        if let Some(login_required) = self.cached_ready {
            events.push(Event::Ready { login_required });
        }
        events
    }

    fn route(&mut self, event: Event, active_clients: &[u64]) -> Vec<(u64, Event)> {
        match event {
            // 连接级广播事件（同时缓存供后续新挂载工作树秒开回放）。
            Event::ImageInput(images) => {
                self.cached_image_input = Some(images);
                active_clients
                    .iter()
                    .map(|&cid| (cid, Event::ImageInput(images)))
                    .collect()
            }
            Event::Capabilities(caps) => {
                self.cached_capabilities = Some(caps);
                active_clients
                    .iter()
                    .map(|&cid| (cid, Event::Capabilities(caps)))
                    .collect()
            }
            Event::Ready { login_required } => {
                self.cached_ready = Some(login_required);
                active_clients
                    .iter()
                    .map(|&cid| (cid, Event::Ready { login_required }))
                    .collect()
            }
            Event::AccountTier(tier) => {
                self.cached_account_tier = Some(tier.clone());
                active_clients
                    .iter()
                    .map(|&cid| (cid, Event::AccountTier(tier.clone())))
                    .collect()
            }
            Event::RateLimits(windows) => active_clients
                .iter()
                .map(|&cid| (cid, Event::RateLimits(windows.clone())))
                .collect(),
            Event::Disconnected(failure) => active_clients
                .iter()
                .map(|&cid| (cid, Event::Disconnected(failure.clone())))
                .collect(),

            // 请求 ID 关联事件（映射回所属客户端的 local_id）。
            Event::RequestFailed(wire_id, failure) => self
                .wire_requests
                .remove(&wire_id)
                .map(|(cid, local_id)| (cid, Event::RequestFailed(local_id, failure)))
                .into_iter()
                .collect(),
            Event::SessionOpened(wire_id, session, turns, cursor) => {
                let Some((cid, local_id)) = self.wire_requests.remove(&wire_id) else {
                    return Vec::new();
                };
                self.session_owners.insert(session.id.clone(), cid);
                vec![(cid, Event::SessionOpened(local_id, session, turns, cursor))]
            }
            Event::Older(wire_id, session, turns, cursor) => self
                .wire_requests
                .remove(&wire_id)
                .map(|(cid, local_id)| (cid, Event::Older(local_id, session, turns, cursor)))
                .into_iter()
                .collect(),
            Event::History(wire_id, sessions, cursor) => self
                .wire_requests
                .remove(&wire_id)
                .map(|(cid, local_id)| (cid, Event::History(local_id, sessions, cursor)))
                .into_iter()
                .collect(),
            Event::Models(wire_id, models, cursor) => self
                .wire_requests
                .remove(&wire_id)
                .map(|(cid, local_id)| (cid, Event::Models(local_id, models, cursor)))
                .into_iter()
                .collect(),
            Event::Skills(wire_id, skills) => self
                .wire_requests
                .remove(&wire_id)
                .map(|(cid, local_id)| (cid, Event::Skills(local_id, skills)))
                .into_iter()
                .collect(),
            Event::Steered(wire_id, text) => self
                .wire_requests
                .remove(&wire_id)
                .map(|(cid, local_id)| (cid, Event::Steered(local_id, text)))
                .into_iter()
                .collect(),
            Event::Acknowledged(wire_id) => self
                .wire_requests
                .remove(&wire_id)
                .map(|(cid, local_id)| (cid, Event::Acknowledged(local_id)))
                .into_iter()
                .collect(),

            // 会话 / 轮次归属事件。
            Event::TurnStarted(Some(wire_id), key) => {
                if let Some((cid, local_id)) = self.wire_requests.remove(&wire_id) {
                    self.session_owners.insert(key.session.clone(), cid);
                    vec![(cid, Event::TurnStarted(Some(local_id), key))]
                } else {
                    self.session_owners
                        .get(&key.session)
                        .copied()
                        .into_iter()
                        .map(|cid| (cid, Event::TurnStarted(None, key.clone())))
                        .collect()
                }
            }
            Event::TurnStarted(None, key) => self
                .session_owners
                .get(&key.session)
                .copied()
                .into_iter()
                .map(|cid| (cid, Event::TurnStarted(None, key.clone())))
                .collect(),
            Event::TurnEnded(key, status) => self
                .session_owners
                .get(&key.session)
                .copied()
                .into_iter()
                .map(|cid| (cid, Event::TurnEnded(key.clone(), status)))
                .collect(),
            Event::SessionHistoryTrimmed {
                session,
                kept_turns,
                trimmed_turns,
            } => self
                .session_owners
                .get(&session)
                .copied()
                .into_iter()
                .map(|cid| {
                    (
                        cid,
                        Event::SessionHistoryTrimmed {
                            session: session.clone(),
                            kept_turns,
                            trimmed_turns,
                        },
                    )
                })
                .collect(),
            Event::Item(key, item, done) => self
                .session_owners
                .get(&key.session)
                .copied()
                .into_iter()
                .map(|cid| (cid, Event::Item(key.clone(), item.clone(), done)))
                .collect(),
            Event::Delta(key, id, kind, text) => self
                .session_owners
                .get(&key.session)
                .copied()
                .into_iter()
                .map(|cid| {
                    (
                        cid,
                        Event::Delta(key.clone(), id.clone(), kind, text.clone()),
                    )
                })
                .collect(),
            Event::Files(key, id, paths, patch) => self
                .session_owners
                .get(&key.session)
                .copied()
                .into_iter()
                .map(|cid| {
                    (
                        cid,
                        Event::Files(key.clone(), id.clone(), paths.clone(), patch.clone()),
                    )
                })
                .collect(),
            Event::SessionTitle(session, title) => self
                .session_owners
                .get(&session)
                .copied()
                .into_iter()
                .map(|cid| (cid, Event::SessionTitle(session.clone(), title.clone())))
                .collect(),
            Event::SessionArchived(session) => {
                if let Some(cid) = self.session_owners.remove(&session) {
                    vec![(cid, Event::SessionArchived(session))]
                } else {
                    active_clients
                        .iter()
                        .map(|&cid| (cid, Event::SessionArchived(session.clone())))
                        .collect()
                }
            }
            Event::Tokens(key, total, recent, window) => self
                .session_owners
                .get(&key.session)
                .copied()
                .into_iter()
                .map(|cid| (cid, Event::Tokens(key.clone(), total, recent, window)))
                .collect(),
            Event::SessionCost(session, cost, currency) => self
                .session_owners
                .get(&session)
                .copied()
                .into_iter()
                .map(|cid| {
                    (
                        cid,
                        Event::SessionCost(session.clone(), cost, currency.clone()),
                    )
                })
                .collect(),
            Event::SessionModes(session, modes, current) => self
                .session_owners
                .get(&session)
                .copied()
                .into_iter()
                .map(|cid| {
                    (
                        cid,
                        Event::SessionModes(session.clone(), modes.clone(), current.clone()),
                    )
                })
                .collect(),
            Event::SessionCommands(session, commands) => self
                .session_owners
                .get(&session)
                .copied()
                .into_iter()
                .map(|cid| {
                    (
                        cid,
                        Event::SessionCommands(session.clone(), commands.clone()),
                    )
                })
                .collect(),
            Event::SessionModels {
                session,
                models,
                current_model,
                current_effort,
            } => self
                .session_owners
                .get(&session)
                .copied()
                .into_iter()
                .map(|cid| {
                    (
                        cid,
                        Event::SessionModels {
                            session: session.clone(),
                            models: models.clone(),
                            current_model: current_model.clone(),
                            current_effort: current_effort.clone(),
                        },
                    )
                })
                .collect(),

            // 审批与交互询问归属事件。
            Event::Approval(approval) => {
                if let Some(&cid) = self.session_owners.get(&approval.turn.session) {
                    self.approval_owners.insert(approval.id, cid);
                    vec![(cid, Event::Approval(approval))]
                } else {
                    Vec::new()
                }
            }
            Event::ApprovalResolved(id) => self
                .approval_owners
                .remove(&id)
                .into_iter()
                .map(|cid| (cid, Event::ApprovalResolved(id)))
                .collect(),
            Event::ApprovalExpired(id) => self
                .approval_owners
                .remove(&id)
                .into_iter()
                .map(|cid| (cid, Event::ApprovalExpired(id)))
                .collect(),
            Event::Elicitation(elicitation) => {
                if let Some(&cid) = self.session_owners.get(&elicitation.session) {
                    self.elicitation_owners.insert(elicitation.id, cid);
                    vec![(cid, Event::Elicitation(elicitation))]
                } else {
                    Vec::new()
                }
            }
            Event::ElicitationResolved(id) => self
                .elicitation_owners
                .remove(&id)
                .into_iter()
                .map(|cid| (cid, Event::ElicitationResolved(id)))
                .collect(),
            Event::ElicitationExpired(id) => self
                .elicitation_owners
                .remove(&id)
                .into_iter()
                .map(|cid| (cid, Event::ElicitationExpired(id)))
                .collect(),
        }
    }
}

struct PooledHandle {
    client_id: u64,
    root: PathBuf,
    inbox: SyncSender<SharedMsg>,
    job_count: Arc<AtomicUsize>,
    events: Option<Receiver<Vec<Event>>>,
    wake_pending: Arc<AtomicBool>,
    next_id: u64,
}

impl Drop for PooledHandle {
    fn drop(&mut self) {
        drop(self.events.take());
        let _ = self.inbox.try_send(SharedMsg::Detach {
            client_id: self.client_id,
        });
    }
}

impl AgentProvider for PooledHandle {
    fn submit(&mut self, command: Command) -> Result<u64, SubmitError> {
        if matches!(
            &command,
            Command::Send { text, context, .. }
                if text.len().saturating_add(context.as_deref().map_or(0, str::len)) > MAX_PROMPT
        ) || matches!(&command, Command::Steer { text, .. } if text.len() > MAX_PROMPT)
        {
            return Err(SubmitError::PromptTooLarge);
        }
        let id = self.next_id;
        if self.job_count.load(Ordering::Acquire) >= MAX_PENDING / 2 {
            return Err(SubmitError::Busy);
        }
        self.job_count.fetch_add(1, Ordering::AcqRel);
        let msg = SharedMsg::Job {
            client_id: self.client_id,
            local_id: id,
            root: self.root.clone(),
            command,
            job_count: Arc::clone(&self.job_count),
        };
        if let Err(error) = self.inbox.try_send(msg) {
            self.job_count.fetch_sub(1, Ordering::AcqRel);
            return Err(match error {
                TrySendError::Full(_) => SubmitError::Busy,
                TrySendError::Disconnected(_) => SubmitError::Disconnected,
            });
        }
        self.next_id += 1;
        Ok(id)
    }

    fn drain(&mut self) -> Vec<Event> {
        self.wake_pending.store(false, Ordering::Release);
        self.events
            .as_ref()
            .into_iter()
            .flat_map(|events| events.try_iter())
            .take(8)
            .flatten()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Approval, ApprovalKind, DeltaKind, Session, TurnKey, TurnStatus};
    use std::path::Path;

    fn dummy_session(id: &str, cwd: &str) -> Session {
        Session {
            id: id.into(),
            cwd: PathBuf::from(cwd),
            title: String::new(),
            model: None,
            effort: None,
            updated_at: None,
        }
    }

    #[test]
    fn router_isolates_wire_ids_and_sessions_across_clients() {
        let mut router = EventRouter::default();
        let active = [10, 20];
        // 两个工作树都提交了自己的 local_id = 2，由共享进程分配不同的 wire_id。
        router.register_wire(100, 10, 2);
        router.register_wire(101, 20, 2);

        let out_a = router.route(
            Event::SessionOpened(100, dummy_session("s-a", "/wt-a"), vec![], None),
            &active,
        );
        assert!(matches!(
            &out_a[..],
            [(10, Event::SessionOpened(2, s, _, _))] if s.id == "s-a" && s.cwd == Path::new("/wt-a")
        ));

        let out_b = router.route(
            Event::SessionOpened(101, dummy_session("s-b", "/wt-b"), vec![], None),
            &active,
        );
        assert!(matches!(
            &out_b[..],
            [(20, Event::SessionOpened(2, s, _, _))] if s.id == "s-b" && s.cwd == Path::new("/wt-b")
        ));

        let key_a = TurnKey {
            session: "s-a".into(),
            turn: "t1".into(),
        };
        let key_b = TurnKey {
            session: "s-b".into(),
            turn: "t2".into(),
        };
        let delta_a = router.route(
            Event::Delta(
                key_a.clone(),
                "m1".into(),
                DeltaKind::Message,
                "hi a".into(),
            ),
            &active,
        );
        assert!(matches!(
            &delta_a[..],
            [(10, Event::Delta(_, _, _, text))] if text == "hi a"
        ));

        let approval_b = router.route(
            Event::Approval(Approval {
                id: 77,
                turn: key_b.clone(),
                item: "i1".into(),
                kind: ApprovalKind::Command,
                details: "ls".into(),
                command: None,
                reviewable: false,
                decisions: Vec::new(),
            }),
            &active,
        );
        assert!(matches!(
            &approval_b[..],
            [(20, Event::Approval(a))] if a.id == 77 && a.turn.session == "s-b"
        ));

        let resolved_b = router.route(Event::ApprovalResolved(77), &active);
        assert!(matches!(
            &resolved_b[..],
            [(20, Event::ApprovalResolved(77))]
        ));

        let ended_a = router.route(Event::TurnEnded(key_a, TurnStatus::Completed), &active);
        assert!(matches!(
            &ended_a[..],
            [(10, Event::TurnEnded(k, TurnStatus::Completed))] if k.session == "s-a"
        ));

        router.register_wire(102, 20, 9);
        let failed = router.route(Event::RequestFailed(102, Failure::Timeout), &active);
        assert!(matches!(
            &failed[..],
            [(20, Event::RequestFailed(9, Failure::Timeout))]
        ));
    }

    #[test]
    fn router_replays_cached_handshake_to_late_attacher() {
        let mut router = EventRouter::default();
        let active = [1];
        let _ = router.route(Event::ImageInput(true), &active);
        let _ = router.route(
            Event::Capabilities(Capabilities {
                compact: true,
                fork: true,
                rename: false,
                archive: false,
                review: false,
                plan_mode: true,
            }),
            &active,
        );
        let _ = router.route(Event::AccountTier(Some("Pro".into())), &active);
        let _ = router.route(
            Event::Ready {
                login_required: false,
            },
            &active,
        );

        let replay = router.replay_handshake();
        assert_eq!(replay.len(), 4);
        assert!(matches!(replay[0], Event::ImageInput(true)));
        assert!(matches!(replay[1], Event::Capabilities(ref c) if c.compact && c.fork));
        assert!(matches!(replay[2], Event::AccountTier(Some(ref t)) if t == "Pro"));
        assert!(matches!(
            replay[3],
            Event::Ready {
                login_required: false
            }
        ));
    }

    #[test]
    fn router_detach_cleans_owned_mappings() {
        let mut router = EventRouter::default();
        router.register_wire(50, 1, 2);
        router.register_wire(51, 2, 2);
        let _ = router.route(
            Event::SessionOpened(50, dummy_session("s1", "/a"), vec![], None),
            &[1, 2],
        );
        let _ = router.route(
            Event::SessionOpened(51, dummy_session("s2", "/b"), vec![], None),
            &[1, 2],
        );
        router.detach(1);
        assert!(
            router
                .route(Event::SessionTitle("s1".into(), Some("x".into())), &[2],)
                .is_empty()
        );
        let kept = router.route(Event::SessionTitle("s2".into(), Some("y".into())), &[2]);
        assert!(
            matches!(&kept[..], [(2, Event::SessionTitle(id, Some(t)))] if id == "s2" && t == "y")
        );
    }

    #[test]
    fn pool_key_separates_backend_root_skip_permissions_and_executable() {
        let base = PoolKey {
            backend: Backend::Antigravity,
            root: PathBuf::from("/tmp/repo-a"),
            skip_permissions: false,
            executable: None,
        };
        let other_root = PoolKey {
            backend: Backend::Antigravity,
            root: PathBuf::from("/tmp/bot-2"),
            skip_permissions: false,
            executable: None,
        };
        let skip = PoolKey {
            backend: Backend::Antigravity,
            root: PathBuf::from("/tmp/repo-a"),
            skip_permissions: true,
            executable: None,
        };
        let custom_exe = PoolKey {
            backend: Backend::Antigravity,
            root: PathBuf::from("/tmp/repo-a"),
            skip_permissions: false,
            executable: Some(PathBuf::from("/opt/agy")),
        };
        let codex = PoolKey {
            backend: Backend::Codex,
            root: PathBuf::from("/tmp/repo-a"),
            skip_permissions: false,
            executable: None,
        };
        assert_ne!(base, other_root);
        assert_ne!(base, skip);
        assert_ne!(base, custom_exe);
        assert_ne!(base, codex);
    }
}
