//! Supervised Codex stdio transport. No pipe or process operation runs on the UI thread.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

mod shutdown;
pub(crate) use shutdown::Shutdown;

use crate::protocol::{Protocol, Reply, request};
use crate::*;

const MAX_FRAME: usize = 8 * 1024 * 1024;
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const BATCH_INTERVAL: Duration = Duration::from_millis(12);
pub(crate) const MAX_PENDING: usize = 64;
#[cfg(target_os = "macos")]
const MACOS_BIN_DIRS: [&str; 2] = ["/opt/homebrew/bin", "/usr/local/bin"];

type Job = (u64, Command);
pub(crate) type EnvResolver = Box<dyn FnOnce() -> ResolvedEnv + Send + 'static>;

fn extra_bin_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(target_os = "macos")]
    dirs.extend(MACOS_BIN_DIRS.into_iter().map(PathBuf::from));
    if let Some(home) = std::env::home_dir()
        && home.is_absolute()
    {
        dirs.push(home.join(".local").join("bin"));
    }
    dirs
}

fn apply_resolved_env(
    process: &mut Process,
    search_path: Option<&OsStr>,
    resolved: &ResolvedEnv,
) -> Result<(), Failure> {
    #[cfg(target_os = "macos")]
    {
        // The npm launcher uses /usr/bin/env node, even when the agent is found by absolute path.
        let dirs = search_path.iter().flat_map(std::env::split_paths);
        let path = std::env::join_paths(dirs.chain(extra_bin_dirs()))
            .map_err(|_| Failure::Start)?;
        process.env("PATH", path);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = search_path;
        if let Some(path) = &resolved.path {
            process.env("PATH", path);
        }
    }
    for (key, value) in &resolved.vars {
        if !key.is_empty() && !value.is_empty() && std::env::var_os(key).is_none() {
            process.env(key, value);
        }
    }
    for key in &resolved.remove_vars {
        if !key.is_empty() {
            process.env_remove(key);
        }
    }
    for (key, value) in &resolved.override_vars {
        if !key.is_empty() && !value.is_empty() {
            process.env(key, value);
        }
    }
    Ok(())
}

enum SupervisorMsg {
    Job(Job),
    Wire(Result<Value, Failure>),
}

/// A lazily launched connection to the locally installed Codex App Server.
pub struct CodexProvider(Transport);

struct Transport {
    inbox: SyncSender<SupervisorMsg>,
    job_count: Arc<std::sync::atomic::AtomicUsize>,
    events: Option<Receiver<Vec<Event>>>,
    wake_pending: Arc<AtomicBool>,
    shutdown: Arc<Shutdown>,
    supervisor: Option<thread::JoinHandle<()>>,
    next_id: u64,
}

impl CodexProvider {
    /// Starts the supervisor. Path discovery, workspace validation, and launch are
    /// performed in the background. Dropping the handle requests child teardown.
    ///
    /// # Errors
    /// The supervisor thread could not be created.
    pub fn connect(
        root: PathBuf,
        executable: Option<PathBuf>,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        Transport::connect_in(Backend::Codex, root, false, executable, None, false, None, wake).map(Self)
    }

    /// Starts Codex in Winc's dedicated directory for chats without a workspace.
    /// The directory is prepared on the supervisor thread.
    /// # Errors
    /// The supervisor thread could not be created.
    pub fn connect_standalone(
        root: PathBuf,
        executable: Option<PathBuf>,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        Transport::connect_in(Backend::Codex, root, true, executable, None, false, None, wake).map(Self)
    }
}

pub(crate) fn connect(
    backend: Backend,
    root: PathBuf,
    standalone: bool,
    executable: Option<PathBuf>,
    resolve_env: Option<EnvResolver>,
    skip_permissions: bool,
    wake: impl Fn() + Send + 'static,
) -> io::Result<Box<dyn AgentProvider>> {
    Ok(Box::new(Transport::connect_in(
        backend,
        root,
        standalone,
        executable,
        resolve_env,
        skip_permissions,
        None,
        wake,
    )?))
}

pub(crate) fn connect_custom_acp(
    spec: winc_config::CustomAcpClient,
    root: PathBuf,
    standalone: bool,
    resolve_env: Option<EnvResolver>,
    skip_permissions: bool,
    wake: impl Fn() + Send + 'static,
) -> io::Result<Box<dyn AgentProvider>> {
    Ok(Box::new(Transport::connect_in(
        Backend::OpenCode,
        root,
        standalone,
        None,
        resolve_env,
        skip_permissions,
        Some(spec),
        wake,
    )?))
}

impl Transport {
    #[allow(clippy::too_many_arguments)]
    fn connect_in(
        backend: Backend,
        root: PathBuf,
        standalone: bool,
        executable: Option<PathBuf>,
        resolve_env: Option<EnvResolver>,
        skip_permissions: bool,
        custom_acp: Option<winc_config::CustomAcpClient>,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let (inbox_tx, inbox_rx) = mpsc::sync_channel(64);
        let job_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker_job_count = Arc::clone(&job_count);
        let wire_inbox = inbox_tx.clone();
        let (out, events) = mpsc::sync_channel(4);
        let wake_pending = Arc::new(AtomicBool::new(false));
        let wake_flag = Arc::clone(&wake_pending);
        let shutdown = Arc::new(Shutdown::default());
        let process_shutdown = Arc::clone(&shutdown);
        let supervisor = thread::Builder::new()
            .name("winc-codex".into())
            .spawn(move || {
                let publish = |events: Vec<Event>| {
                    if events.is_empty() {
                        return Ok(());
                    }
                    // Notify before waiting for capacity too: a sleeping UI cannot
                    // drain a full queue until it has received a wakeup.
                    match out.try_send(events) {
                        Ok(()) => {}
                        Err(TrySendError::Full(events)) => {
                            out.send(events).map_err(|_| ())?;
                        }
                        Err(TrySendError::Disconnected(_)) => return Err(()),
                    }
                    if !wake_flag.swap(true, Ordering::AcqRel) {
                        wake();
                    }
                    Ok(())
                };
                if let Err(failure) = supervise(
                    backend,
                    &root,
                    standalone,
                    executable,
                    resolve_env,
                    skip_permissions,
                    custom_acp,
                    inbox_rx,
                    wire_inbox,
                    worker_job_count,
                    &process_shutdown,
                    &publish,
                ) {
                    let _ = publish(vec![Event::Disconnected(failure)]);
                }
            })?;
        Ok(Self {
            inbox: inbox_tx,
            job_count,
            events: Some(events),
            wake_pending,
            shutdown,
            supervisor: Some(supervisor),
            next_id: 2,
        })
    }

    #[cfg(test)]
    fn with_supervisor(supervisor: thread::JoinHandle<()>) -> Self {
        let (inbox, _rx) = mpsc::sync_channel(1);
        let (_events, events) = mpsc::sync_channel(1);
        Self {
            inbox,
            job_count: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            events: Some(events),
            wake_pending: Arc::new(AtomicBool::new(false)),
            shutdown: Arc::new(Shutdown::default()),
            supervisor: Some(supervisor),
            next_id: 2,
        }
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        self.shutdown.stop();
        // Closing the event receiver first lets a supervisor blocked on a full
        // publish queue observe disconnection and finish. Waiting for the
        // supervisor also waits for the process guard and pipe workers.
        drop(self.events.take());
        if let Some(supervisor) = self.supervisor.take() {
            let _ = supervisor.join();
        }
    }
}

impl AgentProvider for CodexProvider {
    fn submit(&mut self, command: Command) -> Result<u64, SubmitError> {
        self.0.submit(command)
    }

    fn drain(&mut self) -> Vec<Event> {
        self.0.drain()
    }
}

impl AgentProvider for Transport {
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
        if let Err(error) = self.inbox.try_send(SupervisorMsg::Job((id, command))) {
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
            .take(4)
            .flatten()
            .collect()
    }
}

pub(crate) struct ProcessGuard<'a>(pub(crate) Option<Child>, pub(crate) &'a Shutdown);

impl<'a> ProcessGuard<'a> {
    pub(crate) fn new(child: Child, shutdown: &'a Shutdown) -> Self {
        Self(Some(child), shutdown)
    }

    fn take(&mut self) -> Child {
        self.0.take().expect("child still owned")
    }
}

impl Drop for ProcessGuard<'_> {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            self.1.release();
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub(crate) type SpawnedBackend = (
    Child,
    SyncSender<Value>,
    Vec<thread::JoinHandle<()>>,
    PathBuf,
);

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_wire_backend(
    backend: Backend,
    root: &Path,
    standalone: bool,
    executable: Option<PathBuf>,
    resolve_env: Option<EnvResolver>,
    skip_permissions: bool,
    shutdown: &Shutdown,
    on_wire: impl Fn(Result<Value, Failure>) + Send + 'static + Clone,
) -> Result<SpawnedBackend, Failure> {
    let resolved = resolve_env.map(|resolve| resolve()).unwrap_or_default();
    let search_path = resolved
        .path
        .as_deref()
        .map(OsStr::to_os_string)
        .or_else(|| std::env::var_os("PATH"));
    let executable = match backend {
        Backend::Codex => codex_path(executable, search_path.as_deref())?,
        Backend::Antigravity => acp_path("agy", search_path.as_deref())?,
        Backend::Claude => acp_path("claude-agent-acp", search_path.as_deref())?,
        Backend::OpenCode => acp_path("opencode", search_path.as_deref())?,
    };
    let args = backend_args(backend, skip_permissions);
    let root = if standalone {
        standalone_directory(root)?
    } else {
        winc_config::files::canonicalize(root).map_err(|_| Failure::Workspace)?
    };
    if root.to_str().is_none() || !root.is_dir() {
        return Err(Failure::Workspace);
    }
    let mut process = Process::new(executable);
    process
        .args(args)
        .current_dir(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_resolved_env(&mut process, search_path.as_deref(), &resolved)?;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        process.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        process.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let spawned = process.spawn().map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => Failure::ExecutableNotFound,
        _ => Failure::Start,
    })?;
    let mut child = ProcessGuard::new(spawned, shutdown);
    let raw = child.0.as_mut().expect("child");
    shutdown.register(raw).map_err(|_| Failure::Start)?;

    let stdin = raw.stdin.take().ok_or(Failure::Start)?;
    let stdout = raw.stdout.take().ok_or(Failure::Start)?;
    let mut stderr = raw.stderr.take().ok_or(Failure::Start)?;
    let (wire_out, outgoing) = mpsc::sync_channel::<Value>(32);
    let on_wire_stdin = on_wire.clone();
    let on_wire_stdout = on_wire;
    let mut workers = Vec::new();
    workers.push(
        thread::Builder::new()
            .name("winc-codex-stdin".into())
            .spawn(move || {
                let mut pipe = BufWriter::new(stdin);
                for value in outgoing {
                    if serde_json::to_writer(&mut pipe, &value).is_err()
                        || pipe.write_all(b"\n").and_then(|()| pipe.flush()).is_err()
                    {
                        on_wire_stdin(Err(Failure::Exited));
                        break;
                    }
                }
            })
            .map_err(|_| Failure::Start)?,
    );
    workers.push(
        thread::Builder::new()
            .name("winc-codex-stdout".into())
            .spawn(move || {
                let mut pipe = BufReader::new(stdout);
                let mut line = Vec::new();
                loop {
                    let frame = read_frame(&mut pipe, &mut line);
                    let done = frame.is_err();
                    on_wire_stdout(frame);
                    if done {
                        break;
                    }
                }
            })
            .map_err(|_| Failure::Start)?,
    );
    workers.push(
        thread::Builder::new()
            .name("winc-codex-stderr".into())
            .spawn(move || {
                let _ = io::copy(&mut stderr, &mut io::sink());
            })
            .map_err(|_| Failure::Start)?,
    );
    Ok((child.take(), wire_out, workers, root))
}

pub(crate) fn init_wire_client<'a>(
    backend: Backend,
    root: PathBuf,
    skip_permissions: bool,
    wire_out: &'a SyncSender<Value>,
) -> Result<Box<dyn WireClient + 'a>, Failure> {
    if backend == Backend::Codex {
        let mut client = Client::new(root, wire_out);
        client.send_request(
            0,
            request(
                0,
                "initialize",
                json!({
                    "clientInfo": {"name": "winc", "title": "Winc", "version": "1"},
                }),
            ),
            Reply::Initialize,
        )?;
        Ok(Box::new(client))
    } else {
        let client = crate::acp::AcpClient::new(root, wire_out)
            .with_skip_permissions(backend == Backend::Antigravity && skip_permissions);
        client.initialize()?;
        Ok(Box::new(client))
    }
}

fn backend_args(backend: Backend, skip_permissions: bool) -> &'static [&'static str] {
    match backend {
        Backend::Codex => &["app-server"],
        Backend::Antigravity if skip_permissions => &["acp", "--dangerously-skip-permissions"],
        Backend::Antigravity => &["acp"],
        Backend::Claude => &[],
        Backend::OpenCode => &["acp"],
    }
}

#[allow(clippy::too_many_arguments)]
fn supervise(
    backend: Backend,
    root: &Path,
    standalone: bool,
    executable: Option<PathBuf>,
    resolve_env: Option<EnvResolver>,
    skip_permissions: bool,
    custom_acp: Option<winc_config::CustomAcpClient>,
    inbox: Receiver<SupervisorMsg>,
    wire_inbox: SyncSender<SupervisorMsg>,
    job_count: Arc<std::sync::atomic::AtomicUsize>,
    shutdown: &Shutdown,
    publish: &impl Fn(Vec<Event>) -> Result<(), ()>,
) -> Result<(), Failure> {
    let resolved = resolve_env.map(|resolve| resolve()).unwrap_or_default();
    let search_path = resolved
        .path
        .as_deref()
        .map(OsStr::to_os_string)
        .or_else(|| std::env::var_os("PATH"));
    let is_custom = custom_acp.is_some();
    let (executable, args, custom_env) = if let Some(spec) = custom_acp {
        let exe = acp_path(&spec.command, search_path.as_deref())?;
        (exe, spec.args, Some(spec.env))
    } else {
        let exe = match backend {
            Backend::Codex => codex_path(executable, search_path.as_deref())?,
            Backend::Antigravity => acp_path("agy", search_path.as_deref())?,
            Backend::Claude => acp_path("claude-agent-acp", search_path.as_deref())?,
            Backend::OpenCode => acp_path("opencode", search_path.as_deref())?,
        };
        let args = backend_args(backend, skip_permissions)
            .iter()
            .copied()
            .map(str::to_owned)
            .collect();
        (exe, args, None)
    };
    let root = if standalone {
        standalone_directory(root)?
    } else {
        winc_config::files::canonicalize(root).map_err(|_| Failure::Workspace)?
    };
    if root.to_str().is_none() || !root.is_dir() {
        return Err(Failure::Workspace);
    }
    let mut process = Process::new(executable);
    process
        .args(args)
        .current_dir(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_resolved_env(&mut process, search_path.as_deref(), &resolved)?;
    if let Some(env) = custom_env {
        for (k, v) in env {
            process.env(k, v);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        process.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        process.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let spawned = process.spawn().map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => Failure::ExecutableNotFound,
        _ => Failure::Start,
    })?;
    let mut child = ProcessGuard::new(spawned, shutdown);
    let raw = child.0.as_mut().expect("child");
    shutdown.register(raw).map_err(|_| Failure::Start)?;

    let stdin = raw.stdin.take().ok_or(Failure::Start)?;
    let stdout = raw.stdout.take().ok_or(Failure::Start)?;
    let mut stderr = raw.stderr.take().ok_or(Failure::Start)?;
    let (wire_out, outgoing) = mpsc::sync_channel::<Value>(32);
    let incoming_writer = wire_inbox.clone();
    let incoming_reader = wire_inbox;
    let mut workers = Vec::new();
    let result = (|| {
        workers.push(
            thread::Builder::new()
                .name("winc-codex-stdin".into())
                .spawn(move || {
                    let mut pipe = BufWriter::new(stdin);
                    for value in outgoing {
                        if serde_json::to_writer(&mut pipe, &value).is_err()
                            || pipe.write_all(b"\n").and_then(|()| pipe.flush()).is_err()
                        {
                            let _ = incoming_writer.send(SupervisorMsg::Wire(Err(Failure::Exited)));
                            break;
                        }
                    }
                })
                .map_err(|_| Failure::Start)?,
        );
        workers.push(
            thread::Builder::new()
                .name("winc-codex-stdout".into())
                .spawn(move || {
                    let mut pipe = BufReader::new(stdout);
                    let mut line = Vec::new();
                    loop {
                        let frame = read_frame(&mut pipe, &mut line);
                        let done = frame.is_err();
                        if incoming_reader.send(SupervisorMsg::Wire(frame)).is_err() || done {
                            break;
                        }
                    }
                })
                .map_err(|_| Failure::Start)?,
        );
        workers.push(
            thread::Builder::new()
                .name("winc-codex-stderr".into())
                .spawn(move || {
                    // Drain diagnostics separately. Raw stderr can contain local data
                    // or secrets, so it is neither persisted nor sent to the UI.
                    let _ = io::copy(&mut stderr, &mut io::sink());
                })
                .map_err(|_| Failure::Start)?,
        );

        let mut client: Box<dyn WireClient> = if !is_custom && backend == Backend::Codex {
            let mut client = Client::new(root, &wire_out);
            client.send_request(
                0,
                request(
                    0,
                    "initialize",
                    json!({
                        "clientInfo": {"name": "winc", "title": "Winc", "version": "1"},
                    }),
                ),
                Reply::Initialize,
            )?;
            Box::new(client)
        } else {
            let client = crate::acp::AcpClient::new(root, &wire_out)
                .with_skip_permissions(
                    (!is_custom && backend == Backend::Antigravity && skip_permissions)
                        || (is_custom && skip_permissions),
                );
            client.initialize()?;
            Box::new(client)
        };
        loop {
            let mut events = Vec::new();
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
                    } else if events.iter().any(|e| !matches!(e, Event::Delta(..))) {
                        // 控制与生命周期事件（如 Ready / SessionOpened）立即推送，不等待流式合批窗口。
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
                        SupervisorMsg::Job((id, cmd)) => {
                            job_count.fetch_sub(1, Ordering::AcqRel);
                            if client.ready() {
                                client.command(id, cmd, &mut events)?;
                            } else {
                                events.push(Event::RequestFailed(id, Failure::Rejected(-32000)));
                            }
                        }
                        SupervisorMsg::Wire(Ok(value)) => client.receive(value, &mut events)?,
                        SupervisorMsg::Wire(Err(error)) => {
                            failure = Some(error);
                            break;
                        }
                    }
                    if Instant::now() >= deadline {
                        break;
                    }
                }
            }
            client.expire(&mut events)?;
            if publish(events).is_err() {
                return Ok(());
            }
            if let Some(error) = failure {
                return Err(error);
            }
        }
    })();
    drop(child);
    drop(wire_out);
    drop(inbox);
    // The supervisor reaps the process and joins the pipe workers outside the event loop.
    for worker in workers {
        if cfg!(any(unix, windows)) || worker.is_finished() {
            let _ = worker.join();
        }
    }
    result
}

fn standalone_directory(root: &Path) -> Result<PathBuf, Failure> {
    let parent = root.parent().ok_or(Failure::Workspace)?;
    std::fs::create_dir_all(parent).map_err(|_| Failure::Workspace)?;
    let parent = winc_config::files::canonicalize(parent).map_err(|_| Failure::Workspace)?;
    let root = parent.join(root.file_name().ok_or(Failure::Workspace)?);
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(&root) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(Failure::Workspace),
    }
    let resolved = winc_config::files::canonicalize(&root).map_err(|_| Failure::Workspace)?;
    if resolved != root || !resolved.is_dir() {
        return Err(Failure::Workspace);
    }
    Ok(resolved)
}

fn acp_path(name: &str, search_path: Option<&OsStr>) -> Result<PathBuf, Failure> {
    let path = search_path.unwrap_or_default();
    let locations = std::env::split_paths(path).filter(|path| path.is_absolute());
    let locations = locations.chain(extra_bin_dirs());
    let user_bin = std::env::home_dir()
        .filter(|home| name == "opencode" && home.is_absolute())
        .map(|home| home.join(".opencode").join("bin"));
    let locations = locations.chain(user_bin);
    let extensions: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd"]
    } else {
        &[""]
    };
    locations
        .flat_map(|dir| {
            extensions
                .iter()
                .map(move |extension| dir.join(format!("{name}{extension}")))
        })
        .find(|path| path.is_file())
        .ok_or(Failure::ExecutableNotFound)
}

/// Check local CLI discovery without starting a process or sending a prompt.
#[must_use]
pub fn cli_present(backend: Backend, configured: Option<&str>) -> bool {
    let path = std::env::var_os("PATH");
    let found = match backend {
        Backend::Codex => codex_path(configured.map(PathBuf::from), path.as_deref()),
        Backend::Claude => acp_path("claude-agent-acp", path.as_deref()),
        Backend::Antigravity => acp_path("agy", path.as_deref()),
        Backend::OpenCode => acp_path("opencode", path.as_deref()),
    };
    found.is_ok_and(|path| path.is_file())
}

pub(crate) fn resolve_codex_executable(configured: Option<PathBuf>) -> Option<PathBuf> {
    let search_path = std::env::var_os("PATH");
    codex_path(configured, search_path.as_deref()).ok()
}

fn codex_path(
    configured: Option<PathBuf>,
    search_path: Option<&OsStr>,
) -> Result<PathBuf, Failure> {
    let name = if cfg!(windows) { "codex.exe" } else { "codex" };
    if let Some(configured) = configured {
        if !configured.is_absolute() {
            return Err(Failure::ExecutableNotFound);
        }
        return winc_config::files::canonicalize(configured)
            .map_err(|_| Failure::ExecutableNotFound);
    }
    let path = search_path.unwrap_or_default();
    let locations = std::env::split_paths(path).filter(|path| path.is_absolute());
    #[cfg(target_os = "macos")]
    let locations = locations.chain(MACOS_BIN_DIRS.map(PathBuf::from));
    let from_path = locations
        .map(|dir| dir.join(name))
        .find(|path| path.is_file());
    #[cfg(windows)]
    let from_path = from_path.or_else(|| {
        if let Some(installed) = packaged_codex_path() {
            return Some(installed);
        }
        let local_app_data = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
        desktop_codex_path(&local_app_data)
    });
    from_path.ok_or(Failure::ExecutableNotFound)
}

/// Store installations keep the current CLI inside the registered application package.
/// The legacy `LocalAppData` cache can survive upgrades and contain an obsolete CLI.
#[cfg(windows)]
fn packaged_codex_path() -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    let powershell = PathBuf::from(std::env::var_os("SystemRoot")?)
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let output = std::process::Command::new(powershell)
        .args([
            "-NoLogo", "-NoProfile", "-NonInteractive", "-Command",
            "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new(); Get-AppxPackage -Name OpenAI.Codex | Sort-Object Version -Descending | Select-Object -ExpandProperty InstallLocation",
        ])
        .creation_flags(0x08000000)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    packaged_codex_from_locations(std::str::from_utf8(&output.stdout).ok()?)
}

#[cfg(windows)]
fn packaged_codex_from_locations(locations: &str) -> Option<PathBuf> {
    locations
        .lines()
        .filter_map(|line| {
            let root = PathBuf::from(line.trim().trim_start_matches('\u{feff}'));
            root.is_absolute()
                .then(|| root.join("app/resources/codex.exe"))
        })
        .find(|path| path.is_file())
}

/// The desktop app caches its CLI in versioned directories outside the user's PATH.
#[cfg(windows)]
fn desktop_codex_path(local_app_data: &Path) -> Option<PathBuf> {
    if !local_app_data.is_absolute() {
        return None;
    }
    std::fs::read_dir(local_app_data.join("OpenAI").join("Codex").join("bin"))
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| {
            let path = entry.path().join("codex.exe");
            let metadata = path.metadata().ok()?;
            metadata.is_file().then(|| (metadata.modified().ok(), path))
        })
        .max()
        .map(|(_, path)| path)
}

fn read_frame(pipe: &mut impl BufRead, line: &mut Vec<u8>) -> Result<Value, Failure> {
    line.clear();
    loop {
        let input = pipe.fill_buf().map_err(|_| Failure::Exited)?;
        if input.is_empty() {
            return Err(if line.is_empty() {
                Failure::Exited
            } else {
                Failure::Protocol
            });
        }
        let end = input.iter().position(|&b| b == b'\n');
        let count = end.map_or(input.len(), |pos| pos + 1);
        if line.len() + count > MAX_FRAME {
            return Err(Failure::Protocol);
        }
        line.extend_from_slice(&input[..count]);
        pipe.consume(count);
        if end.is_some() {
            return serde_json::from_slice(line).map_err(|_| Failure::Protocol);
        }
    }
}

pub(crate) trait WireClient {
    fn ready(&self) -> bool;
    fn command(
        &mut self,
        id: u64,
        command: Command,
        events: &mut Vec<Event>,
    ) -> Result<(), Failure>;
    /// 以指定工作树根目录执行命令（供跨工作树共享进程池按请求隔离 `cwd`）。
    fn command_in(
        &mut self,
        id: u64,
        command: Command,
        root: &Path,
        events: &mut Vec<Event>,
    ) -> Result<(), Failure> {
        let _ = root;
        self.command(id, command, events)
    }
    fn receive(&mut self, value: Value, events: &mut Vec<Event>) -> Result<(), Failure>;
    fn expire(&mut self, events: &mut Vec<Event>) -> Result<(), Failure>;
}

impl WireClient for Client<'_> {
    fn ready(&self) -> bool {
        self.ready
    }
    fn command(
        &mut self,
        id: u64,
        command: Command,
        events: &mut Vec<Event>,
    ) -> Result<(), Failure> {
        self.command_with_root(id, command, None, events)
    }
    fn command_in(
        &mut self,
        id: u64,
        command: Command,
        root: &Path,
        events: &mut Vec<Event>,
    ) -> Result<(), Failure> {
        self.command_with_root(id, command, Some(root), events)
    }
    fn receive(&mut self, value: Value, events: &mut Vec<Event>) -> Result<(), Failure> {
        self.receive(value, events)
    }
    fn expire(&mut self, events: &mut Vec<Event>) -> Result<(), Failure> {
        self.expire(events)
    }
}

struct Client<'a> {
    root: PathBuf,
    wire: &'a SyncSender<Value>,
    requests: HashMap<u64, (Instant, Reply)>,
    request_roots: HashMap<u64, PathBuf>,
    protocol: Protocol,
    next_approval: u64,
    ready: bool,
}

impl<'a> Client<'a> {
    fn new(root: PathBuf, wire: &'a SyncSender<Value>) -> Self {
        Self {
            root,
            wire,
            requests: HashMap::new(),
            request_roots: HashMap::new(),
            protocol: Protocol::default(),
            next_approval: 0,
            ready: false,
        }
    }

    fn write(&self, value: Value) -> Result<(), Failure> {
        self.wire.try_send(value).map_err(|_| Failure::Exited)
    }

    fn send_request(&mut self, id: u64, value: Value, reply: Reply) -> Result<(), Failure> {
        self.write(value)?;
        self.requests
            .insert(id, (Instant::now() + REQUEST_TIMEOUT, reply));
        Ok(())
    }

    fn command_with_root(
        &mut self,
        id: u64,
        cmd: Command,
        root_override: Option<&Path>,
        events: &mut Vec<Event>,
    ) -> Result<(), Failure> {
        if self.requests.len() >= MAX_PENDING {
            events.push(Event::RequestFailed(id, Failure::Rejected(-32000)));
            return Ok(());
        }
        let approval = match &cmd {
            Command::Approve { approval, .. } => Some(*approval),
            _ => None,
        };
        let target_root = root_override.unwrap_or(&self.root);
        match self.protocol.command(id, cmd, target_root) {
            Ok((message, Some(reply))) => {
                if let Some(custom) = root_override {
                    self.request_roots.insert(id, custom.to_path_buf());
                }
                if let Err(error) = self.send_request(id, message, reply) {
                    self.request_roots.remove(&id);
                    return Err(error);
                }
            }
            Ok((message, None)) => {
                self.write(message)?;
                if let Some(approval) = approval {
                    self.protocol.remove_approval(approval);
                    events.push(Event::ApprovalResolved(approval));
                }
                events.push(Event::Acknowledged(id));
            }
            Err(error) => events.push(Event::RequestFailed(id, error)),
        }
        Ok(())
    }

    fn receive(&mut self, mut value: Value, events: &mut Vec<Event>) -> Result<(), Failure> {
        if let Some(method) = value["method"].as_str() {
            if value["id"].is_string() || value["id"].as_i64().is_some() {
                let id = value["id"].clone();
                let local = self.next_approval;
                self.next_approval += 1;
                if let Some(reply) =
                    self.protocol
                        .server_request(local, id, method, &value["params"], events)
                {
                    self.write(reply)?;
                }
            } else {
                self.protocol.notification(method, &value["params"], events);
            }
            return Ok(());
        }

        let Some(id) = value["id"].as_u64() else {
            return Ok(());
        };
        let Some((_, reply)) = self.requests.remove(&id) else {
            self.request_roots.remove(&id);
            return Ok(());
        };
        let req_root_owned = self.request_roots.remove(&id);
        let req_root = req_root_owned.as_deref().unwrap_or(&self.root);
        if let Some(code) = value["error"]["code"].as_i64() {
            if id < 2 {
                return Err(Failure::Rejected(code));
            }
            if matches!(reply, Reply::RateLimits) {
                events.push(Event::RateLimits(Vec::new()));
                return Ok(());
            }
            events.push(Event::RequestFailed(id, Failure::Rejected(code)));
            return Ok(());
        }
        let result = value["result"].take();
        match reply {
            Reply::Initialize if result.is_object() => {
                self.write(json!({"method": "initialized"}))?;
                self.send_request(
                    1,
                    request(1, "account/read", json!({"refreshToken": false})),
                    Reply::Account,
                )?;
            }
            Reply::Initialize => return Err(Failure::Protocol),
            Reply::ReadOnlyConfig => {
                if let Some(message) = Protocol::start_read_only(id, &result, req_root) {
                    if let Some(custom) = req_root_owned {
                        self.request_roots.insert(id, custom);
                    }
                    self.send_request(id, message, Reply::ReadOnlySession)?;
                } else {
                    events.push(Event::RequestFailed(id, Failure::Protocol));
                }
            }
            Reply::Resume | Reply::ForkSession => {
                if let Some(session) = self.protocol.opened(&result, req_root) {
                    if let Some(custom) = req_root_owned {
                        self.request_roots.insert(id, custom);
                    }
                    self.send_request(id, request(id, "thread/turns/list", json!({
                        "threadId": session.id, "limit": 16, "sortDirection": "desc", "itemsView": "full",
                    })), Reply::Recent(session))?;
                } else {
                    events.push(Event::RequestFailed(id, Failure::Workspace));
                }
            }
            Reply::Account if !result["requiresOpenaiAuth"].is_boolean() => {
                return Err(Failure::Protocol);
            }
            reply => {
                if matches!(reply, Reply::Account) {
                    self.ready = true;
                    events.push(Event::Capabilities(Capabilities {
                        compact: true,
                        fork: true,
                        rename: true,
                        archive: true,
                        review: true,
                        plan_mode: true,
                    }));
                }
                events.push(
                    self.protocol
                        .reply(id, reply, &result, req_root)
                        .unwrap_or(Event::RequestFailed(id, Failure::Protocol)),
                );
            }
        }
        Ok(())
    }

    fn expire(&mut self, events: &mut Vec<Event>) -> Result<(), Failure> {
        let now = Instant::now();
        for response in self.protocol.expire_approvals(now, events) {
            self.write(response)?;
        }
        let mut fatal = false;
        self.requests.retain(|&id, (deadline, reply)| {
            if now < *deadline {
                return true;
            }
            if id < 2 || matches!(reply, Reply::Send(_)) {
                // A lost start acknowledgement can leave an active writing
                // turn. Tear down this connection instead of resending.
                fatal = true;
            }
            self.request_roots.remove(&id);
            events.push(Event::RequestFailed(id, Failure::Timeout));
            false
        });
        if fatal { Err(Failure::Timeout) } else { Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn packaged_discovery_uses_existing_absolute_package_locations() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("winc-packaged-codex-{}", std::process::id()));
        let resources = root.join("app/resources");
        std::fs::create_dir_all(&resources)?;
        let executable = resources.join("codex.exe");
        std::fs::write(&executable, [])?;
        let locations = format!(
            "relative\r\n{}\r\n{}\r\n",
            root.join("missing").display(),
            root.display()
        );
        assert_eq!(packaged_codex_from_locations(&locations), Some(executable));
        assert_eq!(packaged_codex_from_locations("relative\r\n"), None);
        std::fs::remove_dir_all(root)?;
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn desktop_discovery_skips_cache_directories_without_the_cli() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!(
            "winc-codex-discovery-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let bin = root.join("OpenAI").join("Codex").join("bin");
        let installed = bin.join("installed");
        std::fs::create_dir_all(&installed)?;
        std::fs::create_dir(bin.join("incomplete"))?;
        let executable = installed.join("codex.exe");
        std::fs::write(&executable, [])?;
        let found = desktop_codex_path(&root);
        std::fs::remove_dir_all(root)?;
        assert_eq!(found, Some(executable));
        Ok(())
    }

    #[test]
    fn reads_utf8_and_refuses_truncated_or_oversized_frames() {
        let mut scratch = Vec::new();
        let mut input = BufReader::with_capacity(5, "{\"text\":\"你好\"}\r\n{}".as_bytes());
        assert_eq!(
            read_frame(&mut input, &mut scratch).unwrap()["text"],
            "你好"
        );
        assert_eq!(read_frame(&mut input, &mut scratch), Err(Failure::Protocol));
        let oversized = vec![b' '; MAX_FRAME + 1];
        assert_eq!(
            read_frame(&mut &oversized[..], &mut scratch),
            Err(Failure::Protocol)
        );
    }

    #[test]
    fn dropping_transport_waits_for_its_supervisor() {
        let (release, released) = mpsc::channel();
        let finished = Arc::new(AtomicBool::new(false));
        let worker_finished = Arc::clone(&finished);
        let supervisor = thread::spawn(move || {
            let _ = released.recv();
            worker_finished.store(true, Ordering::Release);
        });
        let transport = Transport::with_supervisor(supervisor);
        let (dropped, is_dropped) = mpsc::channel();
        let dropping = thread::spawn(move || {
            drop(transport);
            let _ = dropped.send(());
        });

        assert!(
            is_dropped.recv_timeout(Duration::from_millis(50)).is_err(),
            "drop returned before the supervisor finished"
        );
        release.send(()).unwrap();
        is_dropped.recv_timeout(Duration::from_secs(1)).unwrap();
        dropping.join().unwrap();
        assert!(finished.load(Ordering::Acquire));
    }

    #[test]
    fn rate_limit_failure_does_not_fail_the_connection() {
        let (wire, _outgoing) = mpsc::sync_channel(1);
        let mut client = Client::new(PathBuf::from("workspace"), &wire);
        client
            .requests
            .insert(7, (Instant::now() + REQUEST_TIMEOUT, Reply::RateLimits));
        let mut events = Vec::new();

        client
            .receive(
                json!({"id": 7, "error": {"code": -32600, "message": "auth required"}}),
                &mut events,
            )
            .unwrap();

        assert!(matches!(
            events.as_slice(),
            [Event::RateLimits(limits)] if limits.is_empty()
        ));
        assert!(!client.requests.contains_key(&7));
    }

    #[test]
    fn resolves_executables_from_supplied_path() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!(
            "winc-agent-path-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root)?;
        let agy_name = if cfg!(windows) { "agy.cmd" } else { "agy" };
        let codex_name = if cfg!(windows) { "codex.exe" } else { "codex" };
        let agy = root.join(agy_name);
        let codex = root.join(codex_name);
        std::fs::write(&agy, [])?;
        std::fs::write(&codex, [])?;
        let path = std::env::join_paths([&root]).unwrap();

        let found_agy = acp_path("agy", Some(&path));
        let found_codex = codex_path(None, Some(&path));
        std::fs::remove_dir_all(&root)?;

        assert_eq!(found_agy, Ok(agy));
        assert_eq!(found_codex, Ok(codex));
        Ok(())
    }

    #[test]
    fn antigravity_skip_permissions_adds_flag() {
        assert_eq!(backend_args(Backend::Antigravity, false), &["acp"]);
        assert_eq!(
            backend_args(Backend::Antigravity, true),
            &["acp", "--dangerously-skip-permissions"]
        );
        assert_eq!(backend_args(Backend::Codex, true), &["app-server"]);
        assert!(backend_args(Backend::Claude, true).is_empty());
        assert_eq!(backend_args(Backend::OpenCode, true), &["acp"]);
    }

    #[test]
    fn client_command_in_uses_per_request_root_for_codex_cwd() {
        let (wire, outgoing) = mpsc::sync_channel(4);
        let wt_a = PathBuf::from("/wt-a");
        let wt_b = PathBuf::from("/wt-b");
        let mut client = Client::new(wt_a, &wire);
        let mut events = Vec::new();
        client
            .command_in(10, Command::NewSession, &wt_b, &mut events)
            .unwrap();
        let req = outgoing.recv().unwrap();
        assert_eq!(req["method"], "thread/start");
        assert_eq!(req["params"]["cwd"], "/wt-b");
    }

    #[test]
    fn apply_resolved_env_respects_override_and_remove() {
        let mut process = Process::new("true");
        let resolved = ResolvedEnv {
            path: None,
            vars: vec![("PATH".into(), "/should-not-replace".into())],
            remove_vars: vec!["HTTP_PROXY".into()],
            override_vars: vec![("HTTPS_PROXY".into(), "http://127.0.0.1:9999".into())],
        };
        apply_resolved_env(&mut process, None, &resolved).unwrap();
        let envs: Vec<_> = process.get_envs().collect();
        assert!(
            envs.iter()
                .any(|(k, v)| *k == "HTTP_PROXY" && v.is_none())
        );
        assert!(envs.iter().any(|(k, v)| {
            *k == "HTTPS_PROXY" && *v == Some(OsStr::new("http://127.0.0.1:9999"))
        }));
    }
}
