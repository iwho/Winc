//! 托管的 SSH 动态 SOCKS5 代理隧道（`ssh -N -T -D 127.0.0.1:<port>`）。
//!
//! 固定使用 `BatchMode=yes` 非交互认证（复用 `~/.ssh/config`、密钥和 `SSH_AUTH_SOCK`），
//! 后台线程负责启动、SOCKS5 greeting 就绪探测、定期健康检查、指数退避重连及退出清理。

use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::bridge::socks5_probe;

const READY_TIMEOUT: Duration = Duration::from_secs(20);
const HEALTH_INTERVAL: Duration = Duration::from_secs(15);
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const BACKOFF_SECS: &[u64] = &[1, 2, 5, 10, 30];
const MAX_CONSECUTIVE_FAILURES: u32 = 6;
const MAX_STDERR_LINES: usize = 5;
const MAX_STDERR_BYTES: usize = 512;

/// 隧道规格，比较相等性以决定配置变化时是否重启进程。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SshSpec {
    pub(super) host: String,
    pub(super) port: Option<u16>,
    pub(super) extra_args: Vec<String>,
    pub(super) program: PathBuf,
}

impl SshSpec {
    pub(super) fn new(host: String, port: Option<u16>, extra_args: Vec<String>) -> Self {
        Self {
            host,
            port: port.filter(|&p| p != 0),
            extra_args,
            program: PathBuf::from("ssh"),
        }
    }
}

/// 隧道当前状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SshState {
    Stopped,
    Connecting {
        port: u16,
    },
    Ready {
        port: u16,
    },
    Reconnecting {
        port: u16,
        attempt: u32,
        error: String,
    },
    Failed {
        error: String,
    },
}

pub(super) struct Shared {
    changed: Condvar,
    state: Mutex<SshState>,
    stopped: AtomicBool,
    wake_mu: Mutex<bool>,
    wake_cv: Condvar,
}

impl Shared {
    // Only the per-connection worker waits. Never block the listener or UI.
    pub(super) fn ready_port(&self) -> Option<u16> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (state, _) = self
            .changed
            .wait_timeout_while(state, Duration::from_secs(2), |s| {
                !self.stopped.load(Ordering::Acquire)
                    && matches!(
                        s,
                        SshState::Connecting { .. } | SshState::Reconnecting { .. }
                    )
            })
            .unwrap_or_else(PoisonError::into_inner);
        match *state {
            SshState::Ready { port } if !self.stopped.load(Ordering::Acquire) => Some(port),
            _ => None,
        }
    }

    fn set_state(&self, next: SshState, notify: &(dyn Fn() + Send + Sync)) {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if *guard != next {
            *guard = next;
            self.changed.notify_all();
            drop(guard);
            notify();
        }
    }

    fn sleep_interruptible(&self, duration: Duration) -> bool {
        let deadline = Instant::now() + duration;
        let mut guard = self.wake_mu.lock().unwrap_or_else(PoisonError::into_inner);
        while !self.stopped.load(Ordering::Relaxed) {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let wait = (deadline - now).min(Duration::from_millis(250));
            let (g, _) = self
                .wake_cv
                .wait_timeout(guard, wait)
                .unwrap_or_else(PoisonError::into_inner);
            guard = g;
        }
        true
    }

    fn signal_stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Ok(mut g) = self.wake_mu.lock() {
            *g = true;
            self.wake_cv.notify_all();
        }
    }
}

/// 一个正在托管的 SSH 动态隧道实例。
pub(super) struct SshTunnel {
    pub(super) shared: Arc<Shared>,
    worker: Option<thread::JoinHandle<()>>,
}

impl SshTunnel {
    pub(super) fn start(spec: SshSpec, notify: Arc<dyn Fn() + Send + Sync>) -> Self {
        let shared = Arc::new(Shared {
            changed: Condvar::new(),
            state: Mutex::new(SshState::Stopped),
            stopped: AtomicBool::new(false),
            wake_mu: Mutex::new(false),
            wake_cv: Condvar::new(),
        });
        let worker_spec = spec.clone();
        let worker_shared = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("winc-ssh-proxy".into())
            .spawn(move || supervise(&worker_spec, &worker_shared, &*notify))
            .ok();
        Self { shared, worker }
    }

    pub(super) fn state(&self) -> SshState {
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(super) fn stop(&mut self) {
        self.shared.signal_stop();
        self.shared.changed.notify_all();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for SshTunnel {
    fn drop(&mut self) {
        self.stop();
    }
}

fn supervise(spec: &SshSpec, shared: &Shared, notify: &(dyn Fn() + Send + Sync)) {
    let fixed_port = spec.port;
    let mut active_port = fixed_port;
    let mut failures: u32 = 0;

    while !shared.stopped.load(Ordering::Relaxed) {
        let port = match active_port.or_else(pick_free_port) {
            Some(port) => port,
            None => {
                shared.set_state(
                    SshState::Failed {
                        error: "unable to allocate local loopback port".to_owned(),
                    },
                    notify,
                );
                return;
            }
        };
        if fixed_port.is_none() {
            active_port = Some(port);
        }

        if failures == 0 {
            shared.set_state(SshState::Connecting { port }, notify);
        }

        let (mut child, stderr_tail) = match spawn_ssh(spec, port) {
            Ok(pair) => pair,
            Err(err) => {
                shared.set_state(
                    SshState::Failed {
                        error: format!("failed to start ssh: {err}"),
                    },
                    notify,
                );
                return;
            }
        };

        match wait_until_ready(&mut child, port, shared, &stderr_tail) {
            ReadyOutcome::Ready => {
                failures = 0;
                shared.set_state(SshState::Ready { port }, notify);
                let lost_reason = monitor_until_lost(&mut child, port, shared, &stderr_tail);
                terminate(&mut child);
                if shared.stopped.load(Ordering::Relaxed) {
                    break;
                }
                let reason = lost_reason.unwrap_or_else(|| "SSH tunnel disconnected".to_owned());
                if is_permanent_error(&reason, fixed_port.is_some()) {
                    shared.set_state(SshState::Failed { error: reason }, notify);
                    return;
                }
                failures += 1;
                if failures >= MAX_CONSECUTIVE_FAILURES {
                    shared.set_state(SshState::Failed { error: reason }, notify);
                    return;
                }
                let delay = Duration::from_secs(
                    BACKOFF_SECS[usize::min(failures as usize - 1, BACKOFF_SECS.len() - 1)],
                );
                shared.set_state(
                    SshState::Reconnecting {
                        port,
                        attempt: failures,
                        error: reason,
                    },
                    notify,
                );
                if shared.sleep_interruptible(delay) {
                    break;
                }
            }
            ReadyOutcome::Stopped => {
                terminate(&mut child);
                break;
            }
            ReadyOutcome::Failed(reason) => {
                terminate(&mut child);
                if shared.stopped.load(Ordering::Relaxed) {
                    break;
                }
                // 自动端口竞态被占用时清空并重试一次。
                if fixed_port.is_none()
                    && reason.to_ascii_lowercase().contains("address already in use")
                    && failures < 3
                {
                    active_port = None;
                    failures += 1;
                    continue;
                }
                if is_permanent_error(&reason, fixed_port.is_some()) {
                    shared.set_state(SshState::Failed { error: reason }, notify);
                    return;
                }
                failures += 1;
                if failures >= MAX_CONSECUTIVE_FAILURES {
                    shared.set_state(SshState::Failed { error: reason }, notify);
                    return;
                }
                let delay = Duration::from_secs(
                    BACKOFF_SECS[usize::min(failures as usize - 1, BACKOFF_SECS.len() - 1)],
                );
                shared.set_state(
                    SshState::Reconnecting {
                        port,
                        attempt: failures,
                        error: reason,
                    },
                    notify,
                );
                if shared.sleep_interruptible(delay) {
                    break;
                }
            }
        }
    }

    shared.set_state(SshState::Stopped, notify);
}

enum ReadyOutcome {
    Ready,
    Stopped,
    Failed(String),
}

fn wait_until_ready(
    child: &mut Child,
    port: u16,
    shared: &Shared,
    stderr_tail: &Arc<Mutex<Vec<String>>>,
) -> ReadyOutcome {
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        if shared.stopped.load(Ordering::Relaxed) {
            return ReadyOutcome::Stopped;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let tail = read_stderr_tail(stderr_tail);
                let msg = if tail.is_empty() {
                    format!("ssh exited ({status})")
                } else {
                    tail
                };
                return ReadyOutcome::Failed(msg);
            }
            Ok(None) => {}
            Err(err) => return ReadyOutcome::Failed(format!("failed to wait on ssh: {err}")),
        }
        if socks5_probe(port, Duration::from_millis(500)) {
            return ReadyOutcome::Ready;
        }
        if Instant::now() >= deadline {
            let tail = read_stderr_tail(stderr_tail);
            let msg = if tail.is_empty() {
                "timed out waiting for SSH SOCKS5 tunnel".to_owned()
            } else {
                tail
            };
            return ReadyOutcome::Failed(msg);
        }
        if shared.sleep_interruptible(Duration::from_millis(120)) {
            return ReadyOutcome::Stopped;
        }
    }
}

fn monitor_until_lost(
    child: &mut Child,
    port: u16,
    shared: &Shared,
    stderr_tail: &Arc<Mutex<Vec<String>>>,
) -> Option<String> {
    loop {
        if shared.sleep_interruptible(HEALTH_INTERVAL) {
            return None;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let tail = read_stderr_tail(stderr_tail);
                return Some(if tail.is_empty() {
                    format!("ssh exited ({status})")
                } else {
                    tail
                });
            }
            Ok(None) => {}
            Err(err) => return Some(format!("failed to check ssh status: {err}")),
        }
        if !socks5_probe(port, PROBE_TIMEOUT) {
            let tail = read_stderr_tail(stderr_tail);
            return Some(if tail.is_empty() {
                "SSH SOCKS5 tunnel stopped responding".to_owned()
            } else {
                tail
            });
        }
    }
}

fn spawn_ssh(spec: &SshSpec, port: u16) -> std::io::Result<(Child, Arc<Mutex<Vec<String>>>)> {
    let mut command = Command::new(&spec.program);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if let Some(socket) = winc_backend::remote::agent_socket() {
        command.env("SSH_AUTH_SOCK", socket);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }

    let is_system_ssh = spec.program.as_os_str() == "ssh";
    let (need_keepalive, need_timeout) = if is_system_ssh {
        probe_ssh_options(&spec.host, &spec.extra_args)
    } else {
        (true, true)
    };

    command.args(["-N", "-T"]);
    command.arg("-D").arg(format!("127.0.0.1:{port}"));
    command.args(["-o", "ExitOnForwardFailure=yes"]);
    command.args(["-o", "BatchMode=yes"]);
    if need_keepalive {
        command.args(["-o", "ServerAliveInterval=15"]);
        command.args(["-o", "ServerAliveCountMax=3"]);
    }
    if need_timeout {
        command.args(["-o", "ConnectTimeout=15"]);
    }
    command.args(&spec.extra_args);
    command.arg(&spec.host);

    let mut child = command.spawn()?;
    let tail = Arc::new(Mutex::new(Vec::new()));
    if let Some(stderr) = child.stderr.take() {
        let store = Arc::clone(&tail);
        if let Err(err) = thread::Builder::new()
            .name("winc-ssh-proxy-err".into())
            .spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let mut guard = store.lock().unwrap_or_else(PoisonError::into_inner);
                    if guard.len() >= MAX_STDERR_LINES {
                        guard.remove(0);
                    }
                    guard.push(trimmed.to_owned());
                }
            })
        {
            eprintln!("winc-proxy: failed to spawn ssh stderr reader thread: {err}");
        }
    }
    Ok((child, tail))
}

fn probe_ssh_options(host: &str, extra_args: &[String]) -> (bool, bool) {
    let mut cmd = Command::new("ssh");
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(socket) = winc_backend::remote::agent_socket() {
        cmd.env("SSH_AUTH_SOCK", socket);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.args(extra_args).arg("-G").arg(host);
    let Ok(mut child) = cmd.spawn() else {
        return (false, false);
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return (false, false);
    };
    let reader = thread::spawn(move || {
        let mut out = String::new();
        let _ = std::io::Read::read_to_string(&mut stdout, &mut out);
        out
    });
    let deadline = Instant::now() + Duration::from_secs(4);
    let ok = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(15)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    let text = reader.join().unwrap_or_default();
    if !ok || text.is_empty() {
        return (false, false);
    }
    let mut need_keepalive = true;
    let mut need_timeout = true;
    for line in text.lines() {
        if let Some(val) = line.strip_prefix("serveraliveinterval ") {
            if val.trim() != "0" {
                need_keepalive = false;
            }
        } else if let Some(val) = line.strip_prefix("connecttimeout ")
            && val.trim() != "none"
        {
            need_timeout = false;
        }
    }
    (need_keepalive, need_timeout)
}

fn read_stderr_tail(store: &Arc<Mutex<Vec<String>>>) -> String {
    let lines = store.lock().unwrap_or_else(PoisonError::into_inner);
    let joined = lines.join(" | ");
    if joined.len() <= MAX_STDERR_BYTES {
        joined
    } else {
        let mut end = MAX_STDERR_BYTES;
        while !joined.is_char_boundary(end) {
            end -= 1;
        }
        joined[..end].to_owned()
    }
}

fn is_permanent_error(reason: &str, fixed_port: bool) -> bool {
    let lower = reason.to_ascii_lowercase();
    lower.contains("permission denied")
        || lower.contains("host key verification failed")
        || lower.contains("could not resolve hostname")
        || lower.contains("no such identity")
        || lower.contains("bad configuration option")
        || (fixed_port && lower.contains("address already in use"))
}

fn pick_free_port() -> Option<u16> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
    Some(listener.local_addr().ok()?.port())
}

#[allow(unsafe_code)]
fn terminate(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as libc::pid_t;
        if pid > 0 {
            // SAFETY: child 使用 process_group(0) 创建独立进程组，向负 pid 发送 SIGTERM 清理 ssh 及其 ProxyJump 子进程。
            unsafe {
                libc::kill(-pid, libc::SIGTERM);
            }
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                _ => break,
            }
        }
        if pid > 0 {
            // SAFETY: 超时后强制结束该独立进程组。
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
        let _ = child.wait();
    }
    #[cfg(not(unix))]
    {
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(test)]
impl SshTunnel {
    pub(super) fn simulated(port: u16) -> Self {
        Self {
            shared: Arc::new(Shared {
                changed: Condvar::new(),
                state: Mutex::new(SshState::Ready { port }),
                stopped: AtomicBool::new(false),
                wake_mu: Mutex::new(false),
                wake_cv: Condvar::new(),
            }),
            worker: None,
        }
    }

    pub(super) fn simulate(&self, state: SshState) {
        self.shared.set_state(state, &|| {});
    }
}
