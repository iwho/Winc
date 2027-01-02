//! `winc-aded` 回环 IPC 服务端与客户端传输实现（`127.0.0.1:0` + 随机令牌发现文件）。
//!
//! 零新依赖，跨 Windows / macOS / Linux 一致工作：
//! - [`DaemonServer`] 作为 `ade-state.json` 的唯一写者，托管单个 [`InProcessTransport`]，
//!   在本地回环端口监听并向所有已鉴权客户端广播 [`RuntimeEvent`] 与最新 [`RuntimeSnapshot`]。
//! - [`IpcTransport`] 实现 [`RuntimeTransport`]，普通 `shutdown()` / `Drop` 仅断开客户端连接，
//!   不会杀掉 `winc-aded`（保证关闭 GUI 窗口后会话继续保活）；显式调用
//!   [`IpcTransport::shutdown_daemon`] 才请求守护进程优雅落盘退出。

use std::collections::VecDeque;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use winc_config::Json;

use crate::codec::{
    ClientMessage, MAX_IPC_FRAME, ServerMessage, decode_client_message, decode_server_message,
    encode_client_message, encode_server_message, to_compact_json,
};
use crate::store::{
    KRABO_DISCOVERY_FILE, LEGACY_DISCOVERY_FILE, delivery_path, krabo_state_dir, legacy_state_dir,
};
use crate::transport::{InProcessTransport, ProviderFactory, RuntimeConfig, RuntimeTransport};
use crate::types::{RuntimeCommand, RuntimeError, RuntimeEvent, RuntimeSnapshot};

/// 发现文件格式版本号。
pub const DISCOVERY_VERSION: u32 = 1;

static TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);
static DISCOVERY_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
static CLIENT_ID_SEQ: AtomicU64 = AtomicU64::new(1);

const IPC_READ_POLL: Duration = Duration::from_millis(100);
const IPC_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(20);
const IPC_HEARTBEAT_MAX_MISSES: usize = 3;
const IPC_HEARTBEAT_SLEEP_SLICE: Duration = Duration::from_millis(200);

type ClientList = Arc<Mutex<Vec<(u64, TcpStream)>>>;

/// 写入 `winc-aded.json` 的本地发现信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryRecord {
    /// 协议版本号。
    pub version: u32,
    /// 回环监听端口。
    pub port: u16,
    /// 每次启动生成的随机鉴权令牌。
    pub token: String,
    /// 守护进程 PID。
    pub pid: u32,
}

/// 返回默认的 `krabo-ipc.json` 发现文件路径（与 `krabo-state.json` 同目录）。
#[must_use]
pub fn default_discovery_path() -> Option<PathBuf> {
    Some(krabo_state_dir()?.join(KRABO_DISCOVERY_FILE))
}

/// 返回旧版 `winc-aded.json` 发现文件路径（仅作 CLI 兼容回退）。
#[must_use]
pub fn legacy_discovery_path() -> Option<PathBuf> {
    Some(legacy_state_dir()?.join(LEGACY_DISCOVERY_FILE))
}

/// 解析 CLI 连接使用的发现文件路径：优先 `krabo-ipc.json`，不存在时回退至旧版 `winc-aded.json`。
#[must_use]
pub fn resolve_cli_discovery_path() -> Option<PathBuf> {
    let primary = default_discovery_path();
    if primary.as_ref().is_some_and(|p| p.exists()) {
        return primary;
    }
    let legacy = legacy_discovery_path();
    if legacy.as_ref().is_some_and(|p| p.exists()) {
        return legacy;
    }
    primary.or(legacy)
}

/// 读取并解析本地发现文件。
///
/// # Errors
///
/// 当文件不存在、无法读取或格式非法时返回 I/O 错误。
pub fn read_discovery(path: &Path) -> io::Result<DiscoveryRecord> {
    let record = read_discovery_unversioned(path)?;
    if record.version != DISCOVERY_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported discovery version",
        ));
    }
    Ok(record)
}

fn read_discovery_unversioned(path: &Path) -> io::Result<DiscoveryRecord> {
    let text = fs::read_to_string(path)?;
    let json =
        Json::parse(&text).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad json"))?;
    let version = json
        .get("version")
        .and_then(Json::as_number)
        .map_or(0, |n| n.max(0.0) as u32);
    let port = json
        .get("port")
        .and_then(Json::as_number)
        .and_then(|n| u16::try_from(n.max(0.0) as u32).ok())
        .filter(|&p| p > 0)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad port"))?;
    let token = json
        .get("token")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing token"))?
        .to_owned();
    let pid = json
        .get("pid")
        .and_then(Json::as_number)
        .map_or(0, |n| n.max(0.0) as u32);
    Ok(DiscoveryRecord {
        version,
        port,
        token,
        pid,
    })
}

fn write_discovery_atomic(path: &Path, rec: &DiscoveryRecord) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = Json::object([
        ("version", Json::Number(f64::from(rec.version))),
        ("port", Json::Number(f64::from(rec.port))),
        ("token", Json::String(rec.token.clone())),
        ("pid", Json::Number(f64::from(rec.pid))),
    ]);
    let seq = DISCOVERY_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.{}.{seq}.tmp", std::process::id()));
    let body = format!("{}\n", to_compact_json(&json));
    let mut file = fs::File::create(&tmp)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(body.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)
}

fn remove_discovery_if_owned(path: &Path, pid: u32, token: &str, port: u16) {
    if let Ok(existing) = read_discovery(path)
        && existing.pid == pid
        && existing.token == token
        && existing.port == port
    {
        let _ = fs::remove_file(path);
    }
}

fn instance_conflict() -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        "another winc-aded instance is already running",
    )
}

// Compatibility probe for older daemons which do not acquire the instance lock.
fn discovery_responds(record: &DiscoveryRecord) -> bool {
    use std::io::Read;
    let probe = || -> io::Result<bool> {
        let timeout = Duration::from_millis(300);
        let addr = SocketAddr::from(([127, 0, 0, 1], record.port));
        let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
        stream.set_write_timeout(Some(timeout))?;
        write_line(
            &mut stream,
            &encode_client_message(&ClientMessage::Hello {
                token: record.token.clone(),
            }),
        )?;
        let deadline = std::time::Instant::now() + timeout;
        let mut frame = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() || frame.len() > MAX_IPC_FRAME {
                return Ok(false);
            }
            stream.set_read_timeout(Some(remaining))?;
            let mut chunk = [0; 8192];
            let count = stream.read(&mut chunk)?;
            if count == 0 {
                return Ok(false);
            }
            let newline = chunk[..count].iter().position(|&b| b == b'\n');
            let take = newline.unwrap_or(count);
            if frame.len() + take > MAX_IPC_FRAME {
                return Ok(false);
            }
            frame.extend_from_slice(&chunk[..take]);
            if newline.is_some() {
                break;
            }
        }
        Ok(std::str::from_utf8(&frame).ok().is_some_and(|line| {
            matches!(
                decode_server_message(line),
                Ok(ServerMessage::Welcome { .. })
            )
        }))
    };
    probe().unwrap_or(false)
}

fn generate_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = u128::from(std::process::id());
    let seq = u128::from(TOKEN_SEQ.fetch_add(1, Ordering::Relaxed));
    // 混合时间、进程 ID 与序号，防止可预测令牌；仅用于本机 127.0.0.1 发现校验。
    let a = nanos.wrapping_mul(0x9E37_79B9_7F4A_7C15_u128) ^ (pid << 32) ^ seq;
    let b = (nanos.rotate_left(37)).wrapping_add(seq.wrapping_mul(0xBF58_476D_1CE4_E5B9_u128));
    format!("{a:032x}{b:032x}")
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn read_bounded_line(
    reader: &mut impl BufRead,
    buf: &mut Vec<u8>,
    stop: Option<&AtomicBool>,
) -> io::Result<Option<String>> {
    buf.clear();
    loop {
        if stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Ok(None);
        }
        let chunk = match reader.fill_buf() {
            Ok(c) => c,
            Err(err)
                if stop.is_some()
                    && matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
            {
                continue;
            }
            Err(err) => return Err(err),
        };
        if chunk.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated ipc frame",
            ));
        }
        let nl = chunk.iter().position(|&b| b == b'\n');
        let take = nl.map_or(chunk.len(), |i| i + 1);
        if buf.len() + take > MAX_IPC_FRAME + 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "ipc frame too large",
            ));
        }
        buf.extend_from_slice(&chunk[..take]);
        reader.consume(take);
        if nl.is_some() {
            while buf.last().is_some_and(|&b| b == b'\n' || b == b'\r') {
                buf.pop();
            }
            let text = String::from_utf8(buf.clone())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid utf8"))?;
            return Ok(Some(text));
        }
    }
}

fn write_line(stream: &mut TcpStream, line: &str) -> io::Result<()> {
    stream.write_all(line.as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()
}

/// 独立运行的 `winc-aded` 回环守护进程服务。
pub struct DaemonServer {
    listener: TcpListener,
    // Never unlink the lock file: all contenders must lock the same inode.
    _instance_lock: Option<fs::File>,
    addr: SocketAddr,
    token: String,
    discovery_path: Option<PathBuf>,
    runtime: Arc<Mutex<InProcessTransport>>,
    clients: ClientList,
    stop: Arc<AtomicBool>,
}

/// 后台运行的守护进程句柄（主要用于单元测试）。
pub struct DaemonHandle {
    addr: SocketAddr,
    token: String,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl DaemonHandle {
    /// 返回监听地址。
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// 返回当前鉴权令牌。
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// 请求停止并等待线程退出。
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for DaemonHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

impl DaemonServer {
    /// 绑定本地 `127.0.0.1:0`，可选写入 `winc-aded.json` 发现文件并启动内部单一协调运行时。
    ///
    /// # Errors
    ///
    /// 绑定回环端口或写入发现文件失败时返回 I/O 错误。
    pub fn bind(
        config: RuntimeConfig,
        discovery_path: Option<PathBuf>,
        factory: Arc<dyn ProviderFactory>,
    ) -> io::Result<Self> {
        // Lock before inspecting discovery, and retain the handle through shutdown cleanup.
        let instance_lock = if let Some(path) = &discovery_path {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path.with_extension("lock"))?;
            match file.try_lock() {
                Ok(()) => {}
                Err(std::fs::TryLockError::WouldBlock) => return Err(instance_conflict()),
                Err(std::fs::TryLockError::Error(err)) => return Err(err),
            }
            match read_discovery(path) {
                Ok(existing) if discovery_responds(&existing) => return Err(instance_conflict()),
                Ok(_) => {} // Stale record, possibly an unrelated service reusing the port.
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                // With the exclusive lock held, malformed/unsupported/unreadable records
                // cannot belong to another lock-aware live daemon.
                Err(_) => {
                    // A legacy daemon might not lock, yet still speak the token handshake
                    // despite advertising a different discovery version.
                    if let Ok(existing) = read_discovery_unversioned(path)
                        && discovery_responds(&existing)
                    {
                        return Err(instance_conflict());
                    }
                }
            }
            Some(file)
        } else {
            None
        };
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let token = generate_token();
        let pid = std::process::id();
        if let Some(path) = &discovery_path {
            write_discovery_atomic(
                path,
                &DiscoveryRecord {
                    version: DISCOVERY_VERSION,
                    port: addr.port(),
                    token: token.clone(),
                    pid,
                },
            )?;
        }
        let clients: ClientList = Arc::new(Mutex::new(Vec::new()));
        let wake_flag = Arc::new(AtomicBool::new(false));
        let wake_flag_cb = Arc::clone(&wake_flag);
        let runtime = InProcessTransport::start(config, factory, move || {
            wake_flag_cb.store(true, Ordering::Release);
        });
        let runtime = Arc::new(Mutex::new(runtime));
        let stop = Arc::new(AtomicBool::new(false));

        // 后台事件广播线程：只要有新事件就向全部已鉴权客户端推送事件与最新快照。
        let pump_runtime = Arc::clone(&runtime);
        let pump_clients = Arc::clone(&clients);
        let pump_stop = Arc::clone(&stop);
        let pump_wake = wake_flag;
        thread::Builder::new()
            .name("winc-aded-pump".into())
            .spawn(move || {
                while !pump_stop.load(Ordering::Acquire) {
                    let woke = pump_wake.swap(false, Ordering::AcqRel);
                    let (events, snapshot) = {
                        let Ok(mut rt) = pump_runtime.lock() else {
                            break;
                        };
                        let evs = rt.drain_events();
                        let snap = (!evs.is_empty()).then(|| rt.snapshot());
                        (evs, snap)
                    };
                    if !events.is_empty() {
                        let mut lines: Vec<String> = events
                            .iter()
                            .map(|ev| encode_server_message(&ServerMessage::Event(ev.clone())))
                            .collect();
                        if let Some(snap) = snapshot {
                            lines.push(encode_server_message(&ServerMessage::Snapshot(snap)));
                        }
                        broadcast_lines(&pump_clients, &lines);
                    } else if !woke {
                        thread::sleep(Duration::from_millis(12));
                    }
                }
            })?;

        Ok(Self {
            listener,
            _instance_lock: instance_lock,
            addr,
            token,
            discovery_path,
            runtime,
            clients,
            stop,
        })
    }

    /// 返回监听地址。
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// 返回鉴权令牌。
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// 在后台线程启动接收循环并返回控制句柄。
    ///
    /// # Errors
    ///
    /// 当后台线程无法创建时返回 I/O 错误。
    pub fn spawn(self) -> io::Result<DaemonHandle> {
        let addr = self.addr;
        let token = self.token.clone();
        let stop = Arc::clone(&self.stop);
        let join = thread::Builder::new()
            .name("winc-aded-accept".into())
            .spawn(move || {
                self.run_until_shutdown();
            })?;
        Ok(DaemonHandle {
            addr,
            token,
            stop,
            join: Some(join),
        })
    }

    /// 阻塞运行接收循环直到收到 `Shutdown` 命令或停止标志置位。
    pub fn run_until_shutdown(self) {
        while !self.stop.load(Ordering::Acquire) {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_nodelay(true);
                    let token = self.token.clone();
                    let runtime = Arc::clone(&self.runtime);
                    let clients = Arc::clone(&self.clients);
                    let stop = Arc::clone(&self.stop);
                    if let Err(err) = thread::Builder::new()
                        .name("winc-aded-client".into())
                        .spawn(move || {
                            handle_client(stream, token, runtime, clients, stop);
                        })
                    {
                        eprintln!("winc-aded: failed to spawn client thread: {err}");
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(20));
                }
                Err(_) => break,
            }
        }
        self.stop.store(true, Ordering::Release);
        if let Some(path) = &self.discovery_path {
            remove_discovery_if_owned(path, std::process::id(), &self.token, self.addr.port());
        }
        if let Ok(mut rt) = self.runtime.lock() {
            rt.shutdown();
        }
    }
}

fn broadcast_lines(clients: &ClientList, lines: &[String]) {
    let Ok(mut list) = clients.lock() else {
        return;
    };
    list.retain_mut(|(_, stream)| {
        for line in lines {
            if write_line(stream, line).is_err() {
                return false;
            }
        }
        true
    });
}

struct ClientGuard {
    id: u64,
    clients: ClientList,
}

impl Drop for ClientGuard {
    fn drop(&mut self) {
        if let Ok(mut list) = self.clients.lock() {
            list.retain(|(id, _)| *id != self.id);
        }
    }
}

fn handle_client(
    mut stream: TcpStream,
    expected_token: String,
    runtime: Arc<Mutex<InProcessTransport>>,
    clients: ClientList,
    stop: Arc<AtomicBool>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let Ok(reader_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(reader_stream);
    let mut buf = Vec::new();

    // 首帧必须完成令牌握手，否则立即断开。
    let Ok(Some(first)) = read_bounded_line(&mut reader, &mut buf, None) else {
        return;
    };
    match decode_client_message(&first) {
        Ok(ClientMessage::Hello { token }) if constant_time_eq(&token, &expected_token) => {}
        _ => {
            let _ = write_line(
                &mut stream,
                &encode_server_message(&ServerMessage::Error("unauthorized".to_owned())),
            );
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    }
    let _ = reader.get_ref().set_read_timeout(Some(IPC_READ_POLL));

    let snapshot = match runtime.lock() {
        Ok(rt) => rt.snapshot(),
        Err(_) => return,
    };
    if write_line(
        &mut stream,
        &encode_server_message(&ServerMessage::Welcome { snapshot }),
    )
    .is_err()
    {
        return;
    }
    let client_id = CLIENT_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let _guard = ClientGuard {
        id: client_id,
        clients: Arc::clone(&clients),
    };
    if let Ok(writer_clone) = stream.try_clone()
        && let Ok(mut list) = clients.lock()
    {
        list.push((client_id, writer_clone));
    }

    while let Ok(Some(line)) = read_bounded_line(&mut reader, &mut buf, Some(&stop)) {
        match decode_client_message(&line) {
            Ok(ClientMessage::Command(cmd)) => {
                let is_shutdown = matches!(cmd, RuntimeCommand::Shutdown);
                let result = runtime
                    .lock()
                    .map_err(|_| RuntimeError::Disconnected)
                    .and_then(|mut rt| rt.send(cmd));
                if let Err(err) = result {
                    let _ = write_line(
                        &mut stream,
                        &encode_server_message(&ServerMessage::Error(err.to_string())),
                    );
                }
                if is_shutdown {
                    stop.store(true, Ordering::Release);
                    break;
                }
            }
            Ok(ClientMessage::Ping) => {
                let _ = write_line(&mut stream, &encode_server_message(&ServerMessage::Pong));
            }
            Ok(ClientMessage::Shutdown) => {
                stop.store(true, Ordering::Release);
                break;
            }
            Ok(ClientMessage::Hello { .. }) => {}
            Err(err) => {
                let _ = write_line(
                    &mut stream,
                    &encode_server_message(&ServerMessage::Error(err)),
                );
            }
        }
    }
}

struct HeartbeatConfig {
    interval: Duration,
    max_misses: usize,
    sleep_slice: Duration,
}

impl Default for HeartbeatConfig {
    fn default() -> Self {
        Self {
            interval: IPC_HEARTBEAT_INTERVAL,
            max_misses: IPC_HEARTBEAT_MAX_MISSES,
            sleep_slice: IPC_HEARTBEAT_SLEEP_SLICE,
        }
    }
}

fn heartbeat_step(
    writer: &Arc<Mutex<TcpStream>>,
    events: &Arc<Mutex<VecDeque<RuntimeEvent>>>,
    closed: &Arc<AtomicBool>,
    missed_pongs: &Arc<AtomicUsize>,
    wake: &Arc<dyn Fn() + Send + Sync>,
    max_misses: usize,
) -> bool {
    if closed.load(Ordering::Acquire) {
        return false;
    }
    if missed_pongs.load(Ordering::Acquire) >= max_misses {
        closed.store(true, Ordering::Release);
        if let Ok(mut q) = events.lock() {
            q.push_back(RuntimeEvent::Error(RuntimeError::Disconnected));
        }
        wake();
        return false;
    }
    missed_pongs.fetch_add(1, Ordering::AcqRel);
    let line = encode_client_message(&ClientMessage::Ping);
    let sent = writer
        .lock()
        .is_ok_and(|mut stream| write_line(&mut stream, &line).is_ok());
    if !sent {
        closed.store(true, Ordering::Release);
        wake();
        return false;
    }
    true
}

fn run_heartbeat_loop(
    writer: Arc<Mutex<TcpStream>>,
    events: Arc<Mutex<VecDeque<RuntimeEvent>>>,
    closed: Arc<AtomicBool>,
    missed_pongs: Arc<AtomicUsize>,
    wake: Arc<dyn Fn() + Send + Sync>,
    config: HeartbeatConfig,
) {
    let slice = config.sleep_slice.max(Duration::from_millis(1));
    while !closed.load(Ordering::Acquire) {
        let mut elapsed = Duration::ZERO;
        while elapsed < config.interval {
            if closed.load(Ordering::Acquire) {
                return;
            }
            let step = slice.min(config.interval - elapsed);
            thread::sleep(step);
            elapsed += step;
        }
        if !heartbeat_step(
            &writer,
            &events,
            &closed,
            &missed_pongs,
            &wake,
            config.max_misses,
        ) {
            return;
        }
    }
}

/// 通过回环 TCP 连接 `winc-aded` 的客户端传输实现。
pub struct IpcTransport {
    writer: Option<Arc<Mutex<TcpStream>>>,
    events: Arc<Mutex<VecDeque<RuntimeEvent>>>,
    snapshot: Arc<Mutex<RuntimeSnapshot>>,
    reader: Option<JoinHandle<()>>,
    heartbeat: Option<JoinHandle<()>>,
    closed: Arc<AtomicBool>,
}

impl IpcTransport {
    /// 从发现文件读取端口与令牌并连接 `winc-aded`。
    ///
    /// # Errors
    ///
    /// 当发现文件缺失/非法或守护进程不可达时返回 I/O 错误。
    pub fn connect_from_discovery(
        discovery_path: &Path,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let rec = read_discovery(discovery_path)?;
        let addr = SocketAddr::from(([127, 0, 0, 1], rec.port));
        Self::connect(addr, &rec.token, wake)
    }

    /// 连接到指定地址的 `winc-aded` 并完成令牌握手。
    ///
    /// # Errors
    ///
    /// 连接失败、鉴权失败或首帧非法时返回 I/O 错误。
    pub fn connect(
        addr: SocketAddr,
        token: &str,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        write_line(
            &mut stream,
            &encode_client_message(&ClientMessage::Hello {
                token: token.to_owned(),
            }),
        )?;

        let reader_stream = stream.try_clone()?;
        let mut reader = BufReader::new(reader_stream);
        let mut buf = Vec::new();
        let welcome = read_bounded_line(&mut reader, &mut buf, None)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "daemon closed"))?;
        let initial = match decode_server_message(&welcome) {
            Ok(ServerMessage::Welcome { snapshot }) => snapshot,
            Ok(ServerMessage::Error(msg)) => {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, msg));
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid daemon welcome",
                ));
            }
        };
        let _ = reader.get_ref().set_read_timeout(Some(IPC_READ_POLL));

        let events: Arc<Mutex<VecDeque<RuntimeEvent>>> = Arc::new(Mutex::new(VecDeque::new()));
        let snapshot = Arc::new(Mutex::new(initial));
        let closed = Arc::new(AtomicBool::new(false));
        let missed_pongs = Arc::new(AtomicUsize::new(0));
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let writer = Arc::new(Mutex::new(stream));

        let rx_events = Arc::clone(&events);
        let rx_snapshot = Arc::clone(&snapshot);
        let rx_closed = Arc::clone(&closed);
        let rx_missed = Arc::clone(&missed_pongs);
        let rx_wake = Arc::clone(&wake);
        let reader_join = thread::Builder::new()
            .name("winc-aded-rx".into())
            .spawn(move || {
                while !rx_closed.load(Ordering::Acquire) {
                    let Ok(Some(line)) = read_bounded_line(&mut reader, &mut buf, Some(&rx_closed))
                    else {
                        break;
                    };
                    let decoded = decode_server_message(&line);
                    if decoded.is_ok() {
                        rx_missed.store(0, Ordering::Release);
                    }
                    match decoded {
                        Ok(ServerMessage::Event(ev)) => {
                            if let Ok(mut q) = rx_events.lock() {
                                q.push_back(ev);
                            }
                            rx_wake();
                        }
                        Ok(ServerMessage::Snapshot(snap)) => {
                            if let Ok(mut guard) = rx_snapshot.lock() {
                                *guard = snap;
                            }
                            rx_wake();
                        }
                        Ok(ServerMessage::Welcome { snapshot }) => {
                            if let Ok(mut guard) = rx_snapshot.lock() {
                                *guard = snapshot;
                            }
                            rx_wake();
                        }
                        Ok(ServerMessage::Error(msg)) => {
                            if let Ok(mut q) = rx_events.lock() {
                                q.push_back(RuntimeEvent::Error(RuntimeError::Provider(msg)));
                            }
                            rx_wake();
                        }
                        Ok(ServerMessage::Pong) => {}
                        Err(_) => break,
                    }
                }
                rx_closed.store(true, Ordering::Release);
            })?;

        let hb_writer = Arc::clone(&writer);
        let hb_events = Arc::clone(&events);
        let hb_closed = Arc::clone(&closed);
        let hb_missed = Arc::clone(&missed_pongs);
        let hb_wake = Arc::clone(&wake);
        let heartbeat_join =
            match thread::Builder::new()
                .name("winc-aded-hb".into())
                .spawn(move || {
                    run_heartbeat_loop(
                        hb_writer,
                        hb_events,
                        hb_closed,
                        hb_missed,
                        hb_wake,
                        HeartbeatConfig::default(),
                    );
                }) {
                Ok(handle) => handle,
                Err(err) => {
                    closed.store(true, Ordering::Release);
                    if let Ok(stream) = writer.lock() {
                        let _ = stream.shutdown(Shutdown::Write);
                    }
                    let _ = reader_join.join();
                    return Err(err);
                }
            };

        Ok(Self {
            writer: Some(writer),
            events,
            snapshot,
            reader: Some(reader_join),
            heartbeat: Some(heartbeat_join),
            closed,
        })
    }

    /// 显式请求远端 `winc-aded` 优雅落盘并退出。
    pub fn shutdown_daemon(&mut self) {
        if let Some(writer) = self.writer.as_ref()
            && let Ok(mut stream) = writer.lock()
        {
            let _ = write_line(
                &mut stream,
                &encode_client_message(&ClientMessage::Shutdown),
            );
        }
        self.shutdown();
    }
}

impl RuntimeTransport for IpcTransport {
    fn send(&mut self, command: RuntimeCommand) -> Result<(), RuntimeError> {
        let Some(writer) = self.writer.as_ref() else {
            return Err(RuntimeError::Disconnected);
        };
        let line = encode_client_message(&ClientMessage::Command(command));
        let mut stream = writer.lock().map_err(|_| RuntimeError::Disconnected)?;
        write_line(&mut stream, &line).map_err(|_| RuntimeError::Disconnected)
    }

    fn drain_events(&mut self) -> Vec<RuntimeEvent> {
        self.events
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }

    fn snapshot(&self) -> RuntimeSnapshot {
        self.snapshot.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// 仅断开客户端连接，不停止 `winc-aded` 守护进程。
    fn shutdown(&mut self) {
        self.closed.store(true, Ordering::Release);
        if let Some(writer) = self.writer.take()
            && let Ok(stream) = writer.lock()
        {
            let _ = stream.shutdown(Shutdown::Write);
        }
        if let Some(heartbeat) = self.heartbeat.take() {
            let _ = heartbeat.join();
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

impl Drop for IpcTransport {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Parses CLI arguments for `dispatch` without connecting to `winc-aded`.
fn parse_dispatch_cli_args(
    args: &[String],
) -> Result<(crate::types::DispatchRequest, Option<PathBuf>), String> {
    let mut repo: Option<PathBuf> = None;
    let mut branch: Option<String> = None;
    let mut base_ref: Option<String> = None;
    let mut brief: Option<String> = None;
    let mut brief_file: Option<PathBuf> = None;
    let mut backend: Option<winc_agent::Backend> = None;
    let mut from_bot: Option<String> = None;
    let mut worktree_path: Option<PathBuf> = None;
    let mut model: Option<String> = None;
    let mut effort: Option<String> = None;
    let mut permissions: Option<String> = None;
    let mut discovery_path = resolve_cli_discovery_path();

    let mut i = 0usize;
    while i < args.len() {
        let flag = args[i].as_str();
        let next = |idx: &mut usize| -> Result<String, String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| format!("missing value for {flag}"))
        };
        match flag {
            "--repo" => repo = Some(PathBuf::from(next(&mut i)?)),
            "--branch" => branch = Some(next(&mut i)?),
            "--base" => base_ref = Some(next(&mut i)?),
            "--brief" => brief = Some(next(&mut i)?),
            "--brief-file" => brief_file = Some(PathBuf::from(next(&mut i)?)),
            "--agent" => {
                backend = Some(parse_strict_dispatch_backend("--agent", &next(&mut i)?)?);
            }
            "--fallback" => {
                return Err(
                    "--fallback is not allowed: dispatch must use the configured default client without switching"
                        .to_owned(),
                );
            }
            "--from-bot" => from_bot = Some(next(&mut i)?),
            "--worktree" => worktree_path = Some(PathBuf::from(next(&mut i)?)),
            "--model" => model = Some(next(&mut i)?),
            "--effort" => effort = Some(next(&mut i)?),
            "--permissions" => permissions = Some(parse_dispatch_permissions_flag(&next(&mut i)?)?),
            "--discovery" => discovery_path = Some(PathBuf::from(next(&mut i)?)),
            other => return Err(format!("unknown dispatch argument: {other}")),
        }
        i += 1;
    }

    let resolved_brief = match (brief, brief_file) {
        (Some(_), Some(_)) => {
            return Err("cannot specify both --brief and --brief-file".to_owned());
        }
        (Some(text), None) => text,
        (None, Some(path)) => read_brief_file(&path)?,
        (None, None) => return Err("missing --brief or --brief-file".to_owned()),
    };

    let base_ref = base_ref
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let req = crate::types::DispatchRequest {
        repo: repo.ok_or_else(|| "missing --repo".to_owned())?,
        branch: branch.ok_or_else(|| "missing --branch".to_owned())?,
        base_ref,
        backend,
        brief: resolved_brief,
        from_bot,
        worktree_path,
        model,
        effort,
        permissions,
        fallback_backends: Vec::new(),
    };
    Ok((req, discovery_path))
}

fn read_brief_file(path: &Path) -> Result<String, String> {
    read_utf8_text_file(path, "--brief-file")
}

fn read_utf8_text_file(path: &Path, flag: &str) -> Result<String, String> {
    let raw = fs::read_to_string(path)
        .map_err(|err| format!("failed to read {flag} {}: {err}", path.display()))?;
    let content = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    if content.trim().is_empty() {
        return Err(format!("{flag} {} is empty", path.display()));
    }
    Ok(content.to_owned())
}

fn parse_strict_dispatch_backend(flag: &str, raw: &str) -> Result<winc_agent::Backend, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "codex" => Ok(winc_agent::Backend::Codex),
        "claude" | "claude-code" => Ok(winc_agent::Backend::Claude),
        "agy" | "antigravity" => Ok(winc_agent::Backend::Antigravity),
        "opencode" => Ok(winc_agent::Backend::OpenCode),
        other => Err(format!(
            "invalid {flag} value '{other}': expected codex, claude, antigravity, or opencode"
        )),
    }
}

fn parse_dispatch_permissions_flag(raw: &str) -> Result<String, String> {
    let normalized = raw.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "ask" | "auto" | "full" | "skip" => Ok(normalized),
        other => Err(format!(
            "invalid --permissions value '{other}': expected ask, auto, full, or skip"
        )),
    }
}

/// Parses CLI arguments for `dispatch` and submits a `DispatchTask` over authenticated `winc-aded` IPC.
///
/// Supported flags:
/// `--repo <path> --branch <name> [--base <ref>] (--brief <text> | --brief-file <path>) [--agent <codex|claude|antigravity|opencode>] [--from-bot <id>] [--worktree <path>] [--model <id>] [--effort <level>] [--permissions <ask|auto|full|skip>] [--discovery <path>]`
///
/// # Errors
///
/// Returns a user-facing error message if flags are invalid, `winc-aded` is unavailable,
/// or the runtime rejects the dispatch request.
pub fn run_dispatch_cli(args: &[String]) -> Result<String, String> {
    let (req, discovery_path) = parse_dispatch_cli_args(args)?;
    run_dispatch_request(req, discovery_path)
}

fn connect_dispatch_transport(discovery_path: Option<PathBuf>) -> Result<IpcTransport, String> {
    let discovery =
        discovery_path.ok_or_else(|| "cannot resolve winc-aded.json path".to_owned())?;
    IpcTransport::connect_from_discovery(&discovery, || {}).map_err(|e| {
        format!(
            "failed to connect to winc-aded ({}): {e}",
            discovery.display()
        )
    })
}

fn run_dispatch_request(
    req: crate::types::DispatchRequest,
    discovery_path: Option<PathBuf>,
) -> Result<String, String> {
    let mut transport = connect_dispatch_transport(discovery_path)?;
    transport
        .send(RuntimeCommand::DispatchTask(req))
        .map_err(|e| format!("failed to send dispatch task: {e}"))?;

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        for ev in transport.drain_events() {
            match ev {
                RuntimeEvent::TaskDispatched(rec) => {
                    let out = Json::object([
                        ("dispatchId", Json::String(rec.id)),
                        ("sessionId", Json::String(rec.session_id)),
                        ("branch", Json::String(rec.branch)),
                        (
                            "worktree",
                            Json::String(rec.worktree.to_string_lossy().into_owned()),
                        ),
                        ("backend", Json::String(rec.backend.key().to_owned())),
                        ("status", Json::String(rec.status.as_str().to_owned())),
                    ]);
                    transport.shutdown();
                    return Ok(out.write(0));
                }
                RuntimeEvent::Error(err) => {
                    transport.shutdown();
                    if let crate::types::RuntimeError::Provider(msg) = &err
                        && msg.trim_start().starts_with('{')
                        && Json::parse(msg)
                            .and_then(|j| j.get("error").cloned())
                            .is_some()
                    {
                        return Err(msg.clone());
                    }
                    return Err(format!("dispatch rejected: {err}"));
                }
                _ => {}
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    transport.shutdown();
    Err("timed out waiting for winc-aded dispatch acknowledgement".to_owned())
}

/// Parses CLI arguments for `dispatch cancel <id> [--discovery <path>]`.
fn parse_dispatch_cancel_cli_args(args: &[String]) -> Result<(String, Option<PathBuf>), String> {
    let mut id: Option<String> = None;
    let mut discovery_path = resolve_cli_discovery_path();

    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--discovery" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing value for --discovery".to_owned())?;
                discovery_path = Some(PathBuf::from(val));
            }
            flag if flag.starts_with('-') => {
                return Err(format!("unknown dispatch cancel argument: {flag}"));
            }
            positional => {
                if id.is_some() {
                    return Err(format!(
                        "unexpected extra dispatch cancel argument: {positional}"
                    ));
                }
                id = Some(positional.to_owned());
            }
        }
        i += 1;
    }

    let target_id = id.ok_or_else(|| "missing dispatch id".to_owned())?;
    Ok((target_id, discovery_path))
}

fn validate_dispatch_cancelable(rec: &crate::types::DispatchRecord) -> Result<(), String> {
    match rec.status {
        crate::types::DispatchStatus::Queued | crate::types::DispatchStatus::Running => Ok(()),
        crate::types::DispatchStatus::Completed | crate::types::DispatchStatus::Failed => {
            Err(format!(
                "cannot cancel dispatch {} in terminal status '{}'",
                rec.id,
                rec.status.as_str()
            ))
        }
    }
}

/// 取消指定派工任务（仅允许 `queued` / `running` 状态），必要时向关联活跃会话发送 `StopTurn`。
///
/// 支持参数：`<id> [--discovery <path>]`。
///
/// # Errors
///
/// 参数无效、派工不存在、已处于终态或与 `winc-aded` 通信失败时返回错误。
pub fn run_dispatch_cancel_cli(args: &[String]) -> Result<String, String> {
    let (id, discovery_path) = parse_dispatch_cancel_cli_args(args)?;
    let mut transport = connect_dispatch_transport(discovery_path)?;
    let snap = transport.snapshot();
    let rec = snap
        .dispatches
        .iter()
        .find(|d| d.id == id)
        .ok_or_else(|| format!("dispatch not found: {id}"))?;
    validate_dispatch_cancelable(rec)?;
    let session_id = rec.session_id.clone();
    let has_active_turn = snap
        .sessions
        .iter()
        .any(|s| s.id == session_id && s.active_turn.is_some());

    if has_active_turn {
        transport
            .send(RuntimeCommand::StopTurn {
                session_id: session_id.clone(),
            })
            .map_err(|e| format!("failed to send stop turn: {e}"))?;
    }
    transport
        .send(RuntimeCommand::UpdateDispatchStatus {
            dispatch_id: id.clone(),
            status: crate::types::DispatchStatus::Failed,
            summary: Some("cancelled by cli".to_owned()),
            provider_session_id: None,
            error_code: Some("cancelled".to_owned()),
            retry_at: None,
        })
        .map_err(|e| format!("failed to send cancel dispatch command: {e}"))?;

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        for ev in transport.drain_events() {
            match ev {
                RuntimeEvent::DispatchUpdated(updated) if updated.id == id => {
                    let mut fields = vec![
                        ("id", Json::String(updated.id)),
                        ("status", Json::String(updated.status.as_str().to_owned())),
                        ("sessionId", Json::String(updated.session_id)),
                    ];
                    if let Some(summary) = updated.summary {
                        fields.push(("summary", Json::String(summary)));
                    }
                    if let Some(error_code) = updated.error_code {
                        fields.push(("errorCode", Json::String(error_code)));
                    }
                    transport.shutdown();
                    return Ok(Json::object(fields).write(0));
                }
                RuntimeEvent::Error(crate::types::RuntimeError::SessionNotFound(sid))
                    if sid == session_id => {}
                RuntimeEvent::Error(err) => {
                    transport.shutdown();
                    return Err(format!("dispatch cancel rejected: {err}"));
                }
                _ => {}
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    transport.shutdown();
    Err("timed out waiting for winc-aded dispatch cancel acknowledgement".to_owned())
}

#[derive(Debug, Default, PartialEq, Eq)]
struct DispatchRetryOverrides {
    backend: Option<winc_agent::Backend>,
    model: Option<String>,
    effort: Option<String>,
    permissions: Option<String>,
}

/// Parses CLI arguments for
/// `dispatch retry <id> [--backend <b>] [--model <m>] [--effort <e>] [--permissions <p>] [--discovery <path>]`.
fn parse_dispatch_retry_cli_args(
    args: &[String],
) -> Result<(String, DispatchRetryOverrides, Option<PathBuf>), String> {
    let mut id: Option<String> = None;
    let mut overrides = DispatchRetryOverrides::default();
    let mut discovery_path = resolve_cli_discovery_path();

    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        let next = |idx: &mut usize| -> Result<String, String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| format!("missing value for {arg}"))
        };
        match arg {
            "--backend" => {
                overrides.backend = Some(parse_strict_dispatch_backend("--backend", &next(&mut i)?)?);
            }
            "--model" => overrides.model = Some(next(&mut i)?),
            "--effort" => overrides.effort = Some(next(&mut i)?),
            "--permissions" => {
                overrides.permissions = Some(parse_dispatch_permissions_flag(&next(&mut i)?)?)
            }
            "--discovery" => discovery_path = Some(PathBuf::from(next(&mut i)?)),
            flag if flag.starts_with('-') => {
                return Err(format!("unknown dispatch retry argument: {flag}"));
            }
            positional => {
                if id.is_some() {
                    return Err(format!(
                        "unexpected extra dispatch retry argument: {positional}"
                    ));
                }
                id = Some(positional.to_owned());
            }
        }
        i += 1;
    }

    let target_id = id.ok_or_else(|| "missing dispatch id".to_owned())?;
    Ok((target_id, overrides, discovery_path))
}

fn build_dispatch_retry_request(
    rec: &crate::types::DispatchRecord,
    overrides: DispatchRetryOverrides,
    default_backend: winc_agent::Backend,
) -> Result<crate::types::DispatchRequest, String> {
    if rec.status != crate::types::DispatchStatus::Failed {
        return Err(format!(
            "cannot retry dispatch {} in status '{}': only 'failed' dispatches can be retried",
            rec.id,
            rec.status.as_str()
        ));
    }
    if let Some(requested) = overrides.backend
        && requested != default_backend
    {
        return Err(format!(
            "dispatch client '{}' is not allowed; must use configured default client '{}'",
            requested.key(),
            default_backend.key()
        ));
    }
    Ok(crate::types::DispatchRequest {
        repo: rec.repo.clone(),
        branch: rec.branch.clone(),
        base_ref: rec.base_ref.clone(),
        backend: overrides.backend,
        brief: rec.brief.clone(),
        from_bot: rec.from_bot.clone(),
        worktree_path: Some(rec.worktree.clone()),
        model: overrides.model.or_else(|| rec.model.clone()),
        effort: overrides.effort.or_else(|| rec.effort.clone()),
        permissions: overrides.permissions.or_else(|| rec.permissions.clone()),
        fallback_backends: Vec::new(),
    })
}

/// 重试指定 `failed` 状态的派工记录（复用原工作树与 brief，强制使用当前默认客户端，支持可选覆盖模型/推理强度/权限模式）。
///
/// 支持参数：`<id> [--backend <b>] [--model <m>] [--effort <e>] [--permissions <p>] [--discovery <path>]`。
///
/// # Errors
///
/// 参数无效、派工不存在、非 `failed` 状态、指定了非默认客户端、额度耗尽或与 `winc-aded` 通信失败时返回错误。
pub fn run_dispatch_retry_cli(args: &[String]) -> Result<String, String> {
    let (id, overrides, discovery_path) = parse_dispatch_retry_cli_args(args)?;
    let mut transport = connect_dispatch_transport(discovery_path.clone())?;
    let snap = transport.snapshot();
    transport.shutdown();
    let rec = snap
        .dispatches
        .iter()
        .find(|d| d.id == id)
        .ok_or_else(|| format!("dispatch not found: {id}"))?;
    let default_backend = crate::transport::resolve_dispatch_backend(
        &snap.projects,
        &snap.bots,
        &rec.repo,
        rec.from_bot.as_deref(),
    );
    let req = build_dispatch_retry_request(rec, overrides, default_backend)?;
    run_dispatch_request(req, discovery_path)
}

/// Parses CLI arguments for `dispatch status [id] [--discovery <path>]`.
fn parse_dispatch_status_cli_args(
    args: &[String],
) -> Result<(Option<String>, Option<PathBuf>), String> {
    let mut id: Option<String> = None;
    let mut discovery_path = resolve_cli_discovery_path();

    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--discovery" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "missing value for --discovery".to_owned())?;
                discovery_path = Some(PathBuf::from(val));
            }
            flag if flag.starts_with('-') => {
                return Err(format!("unknown dispatch status argument: {flag}"));
            }
            positional => {
                if id.is_some() {
                    return Err(format!(
                        "unexpected extra dispatch status argument: {positional}"
                    ));
                }
                id = Some(positional.to_owned());
            }
        }
        i += 1;
    }

    Ok((id, discovery_path))
}

fn encode_dispatch_status_item(rec: &crate::types::DispatchRecord) -> Json {
    let mut fields = vec![
        ("id", Json::String(rec.id.clone())),
        ("branch", Json::String(rec.branch.clone())),
        (
            "worktree",
            Json::String(rec.worktree.to_string_lossy().into_owned()),
        ),
        ("backend", Json::String(rec.backend.key().to_owned())),
        ("sessionId", Json::String(rec.session_id.clone())),
        ("status", Json::String(rec.status.as_str().to_owned())),
        ("updatedAt", Json::Number(rec.updated_at as f64)),
    ];
    if let Some(base) = &rec.base_ref {
        fields.push(("baseRef", Json::String(base.clone())));
    }
    if let Some(summary) = &rec.summary {
        fields.push(("summary", Json::String(summary.clone())));
    }
    if let Some(code) = &rec.error_code {
        fields.push(("errorCode", Json::String(code.clone())));
    }
    if let Some(retry_at) = &rec.retry_at {
        fields.push(("retryAt", Json::String(retry_at.clone())));
    }
    Json::object(fields)
}

fn format_dispatch_status_json(
    dispatches: &[crate::types::DispatchRecord],
    id: Option<&str>,
) -> Result<String, String> {
    if let Some(target_id) = id {
        let rec = dispatches
            .iter()
            .find(|d| d.id == target_id)
            .ok_or_else(|| format!("dispatch not found: {target_id}"))?;
        return Ok(encode_dispatch_status_item(rec).write(0));
    }
    let items: Vec<Json> = dispatches.iter().map(encode_dispatch_status_item).collect();
    Ok(Json::object([("dispatches", Json::Array(items))]).write(0))
}

/// 只读查询当前 Winc ADE 的派工记录状态（单条或全部列表），返回简洁 JSON。
///
/// 支持参数：`[id] [--discovery <path>]`。
///
/// # Errors
///
/// 参数无效、未找到运行中的 `winc-ade` / `winc-aded`、连接失败或指定 `id` 不存在时返回错误。
pub fn run_dispatch_status_cli(args: &[String]) -> Result<String, String> {
    let (id, discovery_path) = parse_dispatch_status_cli_args(args)?;
    let discovery =
        discovery_path.ok_or_else(|| "cannot resolve winc-aded.json path".to_owned())?;
    let mut transport = IpcTransport::connect_from_discovery(&discovery, || {}).map_err(|e| {
        format!(
            "failed to connect to winc-aded ({}): {e}",
            discovery.display()
        )
    })?;
    let snap = transport.snapshot();
    transport.shutdown();
    format_dispatch_status_json(&snap.dispatches, id.as_deref())
}

#[derive(Debug, PartialEq, Eq)]
enum ItemCliAction {
    Add {
        req: crate::types::BotItemRequest,
        discovery: Option<PathBuf>,
    },
    List {
        to_bot: Option<String>,
        from_bot: Option<String>,
        status: Option<crate::types::BotItemStatus>,
        discovery: Option<PathBuf>,
    },
    Reassign {
        id: String,
        to_bot: String,
        note: Option<String>,
        expected_version: u64,
        discovery: Option<PathBuf>,
    },
    Done {
        id: String,
        verdict: Option<crate::types::BotItemVerdict>,
        note: String,
        expected_version: u64,
        discovery: Option<PathBuf>,
    },
}

fn parse_item_cli_args(args: &[String]) -> Result<ItemCliAction, String> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err("missing item subcommand: expected add, list, reassign, or done".to_owned());
    };
    let rest = &args[1..];
    let next_val = |idx: &mut usize, flag: &str| -> Result<String, String> {
        *idx += 1;
        rest.get(*idx)
            .cloned()
            .ok_or_else(|| format!("missing value for {flag}"))
    };
    let resolve_note =
        |note: Option<String>, note_file: Option<PathBuf>| -> Result<Option<String>, String> {
            match (note, note_file) {
                (Some(_), Some(_)) => Err("cannot specify both --note and --note-file".to_owned()),
                (Some(text), None) => Ok(Some(text)),
                (None, Some(path)) => Ok(Some(read_utf8_text_file(&path, "--note-file")?)),
                (None, None) => Ok(None),
            }
        };
    let mut discovery = resolve_cli_discovery_path();

    match sub {
        "add" => {
            let mut from_bot: Option<String> = None;
            let mut to_bot: Option<String> = None;
            let mut kind: Option<crate::types::BotItemKind> = None;
            let mut title: Option<String> = None;
            let mut worktree: Option<PathBuf> = None;
            let mut branch: Option<String> = None;
            let mut note: Option<String> = None;
            let mut note_file: Option<PathBuf> = None;
            let mut i = 0usize;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--from" => from_bot = Some(next_val(&mut i, "--from")?),
                    "--to" => to_bot = Some(next_val(&mut i, "--to")?),
                    "--kind" => {
                        let raw = next_val(&mut i, "--kind")?;
                        kind =
                            Some(crate::types::BotItemKind::from_key(&raw).ok_or_else(|| {
                                format!("invalid --kind value '{raw}': expected task or review")
                            })?);
                    }
                    "--title" => title = Some(next_val(&mut i, "--title")?),
                    "--worktree" => worktree = Some(PathBuf::from(next_val(&mut i, "--worktree")?)),
                    "--branch" => branch = Some(next_val(&mut i, "--branch")?),
                    "--note" => note = Some(next_val(&mut i, "--note")?),
                    "--note-file" => {
                        note_file = Some(PathBuf::from(next_val(&mut i, "--note-file")?));
                    }
                    "--discovery" => {
                        discovery = Some(PathBuf::from(next_val(&mut i, "--discovery")?));
                    }
                    other => return Err(format!("unknown item add argument: {other}")),
                }
                i += 1;
            }
            let from_bot = from_bot.ok_or_else(|| "missing required --from".to_owned())?;
            let to_bot = to_bot.ok_or_else(|| "missing required --to".to_owned())?;
            let kind = kind.ok_or_else(|| "missing required --kind".to_owned())?;
            let title = title.ok_or_else(|| "missing required --title".to_owned())?;
            let note = resolve_note(note, note_file)?.unwrap_or_default();
            Ok(ItemCliAction::Add {
                req: crate::types::BotItemRequest {
                    from_bot,
                    to_bot,
                    worktree,
                    branch,
                    kind,
                    title,
                    note,
                },
                discovery,
            })
        }
        "list" => {
            let mut to_bot: Option<String> = None;
            let mut from_bot: Option<String> = None;
            let mut status: Option<crate::types::BotItemStatus> = None;
            let mut i = 0usize;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--to" => to_bot = Some(next_val(&mut i, "--to")?),
                    "--from" => from_bot = Some(next_val(&mut i, "--from")?),
                    "--status" => {
                        let raw = next_val(&mut i, "--status")?;
                        status = Some(crate::types::BotItemStatus::from_key(&raw).ok_or_else(
                            || {
                                format!(
                                    "invalid --status value '{raw}': expected open, done, or cancelled"
                                )
                            },
                        )?);
                    }
                    "--discovery" => {
                        discovery = Some(PathBuf::from(next_val(&mut i, "--discovery")?));
                    }
                    other => return Err(format!("unknown item list argument: {other}")),
                }
                i += 1;
            }
            Ok(ItemCliAction::List {
                to_bot,
                from_bot,
                status,
                discovery,
            })
        }
        "reassign" => {
            let mut id: Option<String> = None;
            let mut to_bot: Option<String> = None;
            let mut expected_version: Option<u64> = None;
            let mut note: Option<String> = None;
            let mut note_file: Option<PathBuf> = None;
            let mut i = 0usize;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--to" => to_bot = Some(next_val(&mut i, "--to")?),
                    "--expected-version" => {
                        let raw = next_val(&mut i, "--expected-version")?;
                        let v = raw.parse::<u64>().ok().filter(|&v| v >= 1).ok_or_else(|| {
                            format!("invalid --expected-version value '{raw}': expected positive integer")
                        })?;
                        expected_version = Some(v);
                    }
                    "--note" => note = Some(next_val(&mut i, "--note")?),
                    "--note-file" => {
                        note_file = Some(PathBuf::from(next_val(&mut i, "--note-file")?));
                    }
                    "--discovery" => {
                        discovery = Some(PathBuf::from(next_val(&mut i, "--discovery")?));
                    }
                    flag if flag.starts_with('-') => {
                        return Err(format!("unknown item reassign argument: {flag}"));
                    }
                    positional => {
                        if id.is_some() {
                            return Err(format!(
                                "unexpected extra item reassign argument: {positional}"
                            ));
                        }
                        id = Some(positional.to_owned());
                    }
                }
                i += 1;
            }
            let id = id.ok_or_else(|| "missing required item <id>".to_owned())?;
            let to_bot = to_bot.ok_or_else(|| "missing required --to".to_owned())?;
            let expected_version =
                expected_version.ok_or_else(|| "missing required --expected-version".to_owned())?;
            let note = resolve_note(note, note_file)?;
            Ok(ItemCliAction::Reassign {
                id,
                to_bot,
                note,
                expected_version,
                discovery,
            })
        }
        "done" => {
            let mut id: Option<String> = None;
            let mut expected_version: Option<u64> = None;
            let mut verdict: Option<crate::types::BotItemVerdict> = None;
            let mut note: Option<String> = None;
            let mut note_file: Option<PathBuf> = None;
            let mut i = 0usize;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--expected-version" => {
                        let raw = next_val(&mut i, "--expected-version")?;
                        let v = raw.parse::<u64>().ok().filter(|&v| v >= 1).ok_or_else(|| {
                            format!("invalid --expected-version value '{raw}': expected positive integer")
                        })?;
                        expected_version = Some(v);
                    }
                    "--verdict" => {
                        let raw = next_val(&mut i, "--verdict")?;
                        verdict = Some(crate::types::BotItemVerdict::from_key(&raw).ok_or_else(
                            || {
                                format!(
                                    "invalid --verdict value '{raw}': expected pass, changes_requested, or reject"
                                )
                            },
                        )?);
                    }
                    "--note" => note = Some(next_val(&mut i, "--note")?),
                    "--note-file" => {
                        note_file = Some(PathBuf::from(next_val(&mut i, "--note-file")?));
                    }
                    "--discovery" => {
                        discovery = Some(PathBuf::from(next_val(&mut i, "--discovery")?));
                    }
                    flag if flag.starts_with('-') => {
                        return Err(format!("unknown item done argument: {flag}"));
                    }
                    positional => {
                        if id.is_some() {
                            return Err(format!(
                                "unexpected extra item done argument: {positional}"
                            ));
                        }
                        id = Some(positional.to_owned());
                    }
                }
                i += 1;
            }
            let id = id.ok_or_else(|| "missing required item <id>".to_owned())?;
            let expected_version =
                expected_version.ok_or_else(|| "missing required --expected-version".to_owned())?;
            let note = resolve_note(note, note_file)?.unwrap_or_default();
            Ok(ItemCliAction::Done {
                id,
                verdict,
                note,
                expected_version,
                discovery,
            })
        }
        other => Err(format!(
            "unknown item subcommand '{other}': expected add, list, reassign, or done"
        )),
    }
}

fn encode_bot_item_cli_json(rec: &crate::types::BotItemRecord) -> Json {
    let mut fields = vec![
        ("id", Json::String(rec.id.clone())),
        ("fromBot", Json::String(rec.from_bot.clone())),
        ("toBot", Json::String(rec.to_bot.clone())),
        ("kind", Json::String(rec.kind.as_key().to_owned())),
        ("status", Json::String(rec.status.as_key().to_owned())),
        ("title", Json::String(rec.title.clone())),
        ("note", Json::String(rec.note.clone())),
        ("version", Json::Number(rec.version as f64)),
        ("createdAt", Json::Number(rec.created_at as f64)),
        ("updatedAt", Json::Number(rec.updated_at as f64)),
    ];
    if let Some(wt) = &rec.worktree {
        fields.push(("worktree", Json::String(wt.to_string_lossy().into_owned())));
    }
    if let Some(br) = &rec.branch {
        fields.push(("branch", Json::String(br.clone())));
    }
    if let Some(verdict) = rec.verdict {
        fields.push(("verdict", Json::String(verdict.as_key().to_owned())));
    }
    Json::object(fields)
}

/// 通过 `winc-aded` IPC 管理 Bot Item 任务单（`add` / `list` / `reassign` / `done`）。
///
/// # Errors
///
/// 参数无效、未找到运行中的 `winc-ade` / `winc-aded`、连接失败或运行时拒收命令时返回错误。
pub fn run_item_cli(args: &[String]) -> Result<String, String> {
    let action = parse_item_cli_args(args)?;
    let (cmd_opt, expected_id, discovery_path, filter) = match action {
        ItemCliAction::Add { req, discovery } => (
            Some(RuntimeCommand::CreateBotItem(req)),
            None,
            discovery,
            None,
        ),
        ItemCliAction::List {
            to_bot,
            from_bot,
            status,
            discovery,
        } => (None, None, discovery, Some((to_bot, from_bot, status))),
        ItemCliAction::Reassign {
            id,
            to_bot,
            note,
            expected_version,
            discovery,
        } => (
            Some(RuntimeCommand::ReassignBotItem {
                id: id.clone(),
                to_bot,
                note,
                expected_version,
            }),
            Some(id),
            discovery,
            None,
        ),
        ItemCliAction::Done {
            id,
            verdict,
            note,
            expected_version,
            discovery,
        } => (
            Some(RuntimeCommand::CompleteBotItem {
                id: id.clone(),
                verdict,
                note,
                expected_version,
            }),
            Some(id),
            discovery,
            None,
        ),
    };

    let discovery =
        discovery_path.ok_or_else(|| "cannot resolve winc-aded.json path".to_owned())?;
    let mut transport = IpcTransport::connect_from_discovery(&discovery, || {}).map_err(|e| {
        format!(
            "failed to connect to winc-aded ({}): {e}",
            discovery.display()
        )
    })?;

    if let Some((to_bot, from_bot, status)) = filter {
        let snap = transport.snapshot();
        transport.shutdown();
        let ledger = if default_discovery_path().as_ref() == Some(&discovery)
            || legacy_discovery_path().as_ref() == Some(&discovery)
        {
            delivery_path().and_then(|p| crate::delivery::Ledger::load(&p).ok())
        } else {
            None
        };
        let items: Vec<Json> = snap
            .items
            .iter()
            .filter(|it| to_bot.as_deref().is_none_or(|t| it.to_bot == t))
            .filter(|it| from_bot.as_deref().is_none_or(|f| it.from_bot == f))
            .filter_map(|it| {
                let mut item = it.clone();
                let mut progress = None;
                let mut dismissed = None;
                if item.kind == crate::BotItemKind::Merge
                    && let Some(l) = ledger.as_ref()
                {
                    if l.is_closed(&it.id) {
                        item.status = crate::BotItemStatus::Done;
                    }
                    progress = l.entries.get(&it.id);
                    dismissed = l.dismissed.get(&it.id);
                }
                if status.is_some_and(|s| s != item.status) {
                    return None;
                }
                let mut encoded = encode_bot_item_cli_json(&item);
                if (progress.is_some() || dismissed.is_some())
                    && let Json::Object(fields) = &mut encoded
                {
                    let mut delivery_fields = Vec::new();
                    if let Some(p) = progress {
                        delivery_fields.push(("merged", Json::Bool(p.merged)));
                        delivery_fields.push(("tested", Json::Bool(p.tested)));
                        delivery_fields.push(("pushed", Json::Bool(p.pushed)));
                        delivery_fields.push(("error", Json::String(p.error.clone())));
                    }
                    if let Some(reason) = dismissed {
                        delivery_fields.push(("dismissed", Json::String(reason.clone())));
                    }
                    fields.insert("delivery".into(), Json::object(delivery_fields));
                }
                Some(encoded)
            })
            .collect();
        return Ok(Json::Array(items).write(0));
    }

    let cmd = cmd_opt.ok_or_else(|| "non-list action must carry command".to_owned())?;
    transport
        .send(cmd)
        .map_err(|e| format!("failed to send item command: {e}"))?;

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        for ev in transport.drain_events() {
            match ev {
                RuntimeEvent::BotItemUpdated(rec) => {
                    if expected_id.as_deref().is_some_and(|id| rec.id != id) {
                        continue;
                    }
                    transport.shutdown();
                    return Ok(encode_bot_item_cli_json(&rec).write(0));
                }
                RuntimeEvent::Error(err) => {
                    transport.shutdown();
                    return Err(format!("item rejected: {err}"));
                }
                _ => {}
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    transport.shutdown();
    Err("timed out waiting for winc-aded item acknowledgement".to_owned())
}

fn parse_strict_backend(raw: &str) -> Result<winc_agent::Backend, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "codex" => Ok(winc_agent::Backend::Codex),
        "claude" | "claude-code" => Ok(winc_agent::Backend::Claude),
        "agy" | "antigravity" => Ok(winc_agent::Backend::Antigravity),
        other => Err(format!(
            "invalid --backend value '{other}': expected codex, claude, or agy"
        )),
    }
}

fn parse_bool_flag(flag: &str, raw: &str) -> Result<bool, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        other => Err(format!(
            "invalid {flag} value '{other}': expected true or false"
        )),
    }
}

fn parse_u8_flag(flag: &str, raw: &str) -> Result<u8, String> {
    raw.trim()
        .parse::<u8>()
        .map_err(|_| format!("invalid {flag} value '{raw}': expected integer 0..=255"))
}

fn read_utf8_prompt_file(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path)
        .map_err(|e| format!("failed to read --prompt-file '{}': {e}", path.display()))?;
    let text = String::from_utf8(bytes)
        .map_err(|e| format!("--prompt-file '{}' is not valid UTF-8: {e}", path.display()))?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned())
}

fn encode_bot_cli_json(rec: &crate::types::BotRecord) -> Json {
    let mut fields = vec![
        ("id", Json::String(rec.id.clone())),
        ("name", Json::String(rec.name.clone())),
        ("backend", Json::String(rec.backend.key().to_owned())),
        ("systemPrompt", Json::String(rec.system_prompt.clone())),
        ("memoryEnabled", Json::Bool(rec.memory_enabled)),
        (
            "sessions",
            Json::Array(
                rec.sessions
                    .iter()
                    .map(|s| {
                        Json::object([
                            ("id", Json::String(s.id.clone())),
                            ("title", Json::String(s.title.clone())),
                            ("updatedAt", Json::Number(s.updated_at as f64)),
                        ])
                    })
                    .collect(),
            ),
        ),
        ("createdAt", Json::Number(rec.created_at as f64)),
    ];
    if let Some(dir) = &rec.workspace_dir {
        fields.push((
            "workspaceDir",
            Json::String(dir.to_string_lossy().into_owned()),
        ));
    }
    if let Some(avatar) = &rec.avatar {
        fields.push(("avatar", Json::String(avatar.clone())));
    }
    if let Some(color) = rec.color {
        fields.push(("color", Json::Number(f64::from(color))));
    }
    Json::object(fields)
}

enum BotCliAction {
    Help,
    List {
        discovery: Option<PathBuf>,
    },
    Get {
        id: String,
        discovery: Option<PathBuf>,
    },
    Create {
        req: crate::types::BotCreateRequest,
        discovery: Option<PathBuf>,
    },
    Update {
        req: crate::types::BotUpdateRequest,
        discovery: Option<PathBuf>,
    },
}

fn bot_cli_help_json() -> String {
    Json::object([
        (
            "usage",
            Json::String("krabo bot <list|get|create|update> [options]".to_owned()),
        ),
        (
            "commands",
            Json::Array(vec![
                Json::String("list [--discovery <path>]".to_owned()),
                Json::String("get <id> [--discovery <path>]".to_owned()),
                Json::String(
                    "create --name <name> [--backend <codex|claude|agy>] [--workspace <dir>] [--prompt <text> | --prompt-file <path>] [--avatar <key>] [--color <0-255>] [--memory <true|false>] [--discovery <path>]"
                        .to_owned(),
                ),
                Json::String(
                    "update <id> [--name <name>] [--backend <codex|claude|agy>] [--workspace <dir> | --clear-workspace] [--prompt <text> | --prompt-file <path> | --clear-prompt] [--avatar <key> | --clear-avatar] [--color <0-255> | --clear-color] [--memory <true|false>] [--discovery <path>]"
                        .to_owned(),
                ),
            ]),
        ),
    ])
    .write(0)
}

fn parse_bot_cli_args(args: &[String]) -> Result<BotCliAction, String> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(
            "missing bot subcommand: expected list, get, create, or update (try --help)".to_owned(),
        );
    };
    let rest = &args[1..];
    let next_val = |i: &mut usize, flag: &str| -> Result<String, String> {
        *i += 1;
        rest.get(*i)
            .cloned()
            .ok_or_else(|| format!("missing value for {flag}"))
    };
    let set_once = |slot: &mut Option<String>, flag: &str, val: String| -> Result<(), String> {
        if slot.is_some() {
            return Err(format!("duplicate argument: {flag}"));
        }
        *slot = Some(val);
        Ok(())
    };

    match sub {
        "--help" | "-h" | "help" => Ok(BotCliAction::Help),
        "list" => {
            let mut discovery: Option<String> = None;
            let mut i = 0usize;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--discovery" => set_once(
                        &mut discovery,
                        "--discovery",
                        next_val(&mut i, "--discovery")?,
                    )?,
                    "--help" | "-h" => return Ok(BotCliAction::Help),
                    other => return Err(format!("unknown bot list argument: {other}")),
                }
                i += 1;
            }
            Ok(BotCliAction::List {
                discovery: discovery.map(PathBuf::from).or_else(resolve_cli_discovery_path),
            })
        }
        "get" => {
            let mut id: Option<String> = None;
            let mut discovery: Option<String> = None;
            let mut i = 0usize;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--discovery" => set_once(
                        &mut discovery,
                        "--discovery",
                        next_val(&mut i, "--discovery")?,
                    )?,
                    "--help" | "-h" => return Ok(BotCliAction::Help),
                    flag if flag.starts_with('-') => {
                        return Err(format!("unknown bot get argument: {flag}"));
                    }
                    positional => {
                        if id.is_some() {
                            return Err(format!("unexpected extra bot get argument: {positional}"));
                        }
                        id = Some(positional.to_owned());
                    }
                }
                i += 1;
            }
            let id = id.ok_or_else(|| "missing required bot <id>".to_owned())?;
            crate::transport::validate_bot_id(&id)?;
            Ok(BotCliAction::Get {
                id,
                discovery: discovery.map(PathBuf::from).or_else(resolve_cli_discovery_path),
            })
        }
        "create" => {
            let mut name: Option<String> = None;
            let mut backend: Option<String> = None;
            let mut workspace: Option<String> = None;
            let mut prompt: Option<String> = None;
            let mut prompt_file: Option<String> = None;
            let mut avatar: Option<String> = None;
            let mut color: Option<String> = None;
            let mut memory: Option<String> = None;
            let mut discovery: Option<String> = None;
            let mut i = 0usize;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--name" => set_once(&mut name, "--name", next_val(&mut i, "--name")?)?,
                    "--backend" => {
                        set_once(&mut backend, "--backend", next_val(&mut i, "--backend")?)?
                    }
                    "--workspace" => set_once(
                        &mut workspace,
                        "--workspace",
                        next_val(&mut i, "--workspace")?,
                    )?,
                    "--prompt" => set_once(&mut prompt, "--prompt", next_val(&mut i, "--prompt")?)?,
                    "--prompt-file" => set_once(
                        &mut prompt_file,
                        "--prompt-file",
                        next_val(&mut i, "--prompt-file")?,
                    )?,
                    "--avatar" => set_once(&mut avatar, "--avatar", next_val(&mut i, "--avatar")?)?,
                    "--color" => set_once(&mut color, "--color", next_val(&mut i, "--color")?)?,
                    "--memory" => set_once(&mut memory, "--memory", next_val(&mut i, "--memory")?)?,
                    "--discovery" => set_once(
                        &mut discovery,
                        "--discovery",
                        next_val(&mut i, "--discovery")?,
                    )?,
                    "--help" | "-h" => return Ok(BotCliAction::Help),
                    other => return Err(format!("unknown bot create argument: {other}")),
                }
                i += 1;
            }
            if prompt.is_some() && prompt_file.is_some() {
                return Err("cannot specify both --prompt and --prompt-file".to_owned());
            }
            let name = name
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "missing or empty required --name".to_owned())?;
            let backend = match backend {
                Some(raw) => parse_strict_backend(&raw)?,
                None => winc_agent::Backend::Codex,
            };
            let workspace_dir = match workspace {
                Some(raw) => {
                    let p = PathBuf::from(raw);
                    crate::transport::validate_bot_workspace_dir(&p)?;
                    Some(p)
                }
                None => None,
            };
            let system_prompt = match (prompt, prompt_file) {
                (Some(p), None) => p,
                (None, Some(path)) => read_utf8_prompt_file(Path::new(&path))?,
                _ => String::new(),
            };
            let color = match color {
                Some(raw) => Some(parse_u8_flag("--color", &raw)?),
                None => None,
            };
            let memory_enabled = match memory {
                Some(raw) => parse_bool_flag("--memory", &raw)?,
                None => true,
            };
            Ok(BotCliAction::Create {
                req: crate::types::BotCreateRequest {
                    name,
                    backend,
                    workspace_dir,
                    system_prompt,
                    avatar: avatar.map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()),
                    color,
                    memory_enabled,
                },
                discovery: discovery.map(PathBuf::from).or_else(resolve_cli_discovery_path),
            })
        }
        "update" => {
            let mut id: Option<String> = None;
            let mut name: Option<String> = None;
            let mut backend: Option<String> = None;
            let mut workspace: Option<String> = None;
            let mut clear_workspace = false;
            let mut prompt: Option<String> = None;
            let mut prompt_file: Option<String> = None;
            let mut clear_prompt = false;
            let mut avatar: Option<String> = None;
            let mut clear_avatar = false;
            let mut color: Option<String> = None;
            let mut clear_color = false;
            let mut memory: Option<String> = None;
            let mut discovery: Option<String> = None;
            let mut i = 0usize;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--name" => set_once(&mut name, "--name", next_val(&mut i, "--name")?)?,
                    "--backend" => {
                        set_once(&mut backend, "--backend", next_val(&mut i, "--backend")?)?
                    }
                    "--workspace" => set_once(
                        &mut workspace,
                        "--workspace",
                        next_val(&mut i, "--workspace")?,
                    )?,
                    "--clear-workspace" => clear_workspace = true,
                    "--prompt" => set_once(&mut prompt, "--prompt", next_val(&mut i, "--prompt")?)?,
                    "--prompt-file" => set_once(
                        &mut prompt_file,
                        "--prompt-file",
                        next_val(&mut i, "--prompt-file")?,
                    )?,
                    "--clear-prompt" => clear_prompt = true,
                    "--avatar" => set_once(&mut avatar, "--avatar", next_val(&mut i, "--avatar")?)?,
                    "--clear-avatar" => clear_avatar = true,
                    "--color" => set_once(&mut color, "--color", next_val(&mut i, "--color")?)?,
                    "--clear-color" => clear_color = true,
                    "--memory" => set_once(&mut memory, "--memory", next_val(&mut i, "--memory")?)?,
                    "--discovery" => set_once(
                        &mut discovery,
                        "--discovery",
                        next_val(&mut i, "--discovery")?,
                    )?,
                    "--help" | "-h" => return Ok(BotCliAction::Help),
                    flag if flag.starts_with('-') => {
                        return Err(format!("unknown bot update argument: {flag}"));
                    }
                    positional => {
                        if id.is_some() {
                            return Err(format!(
                                "unexpected extra bot update argument: {positional}"
                            ));
                        }
                        id = Some(positional.to_owned());
                    }
                }
                i += 1;
            }
            let id = id.ok_or_else(|| "missing required bot <id>".to_owned())?;
            crate::transport::validate_bot_id(&id)?;
            if workspace.is_some() && clear_workspace {
                return Err("cannot specify both --workspace and --clear-workspace".to_owned());
            }
            if (prompt.is_some() as u8) + (prompt_file.is_some() as u8) + (clear_prompt as u8) > 1 {
                return Err("cannot combine --prompt, --prompt-file, and --clear-prompt".to_owned());
            }
            if avatar.is_some() && clear_avatar {
                return Err("cannot specify both --avatar and --clear-avatar".to_owned());
            }
            if color.is_some() && clear_color {
                return Err("cannot specify both --color and --clear-color".to_owned());
            }
            let workspace_dir = if clear_workspace {
                Some(None)
            } else if let Some(raw) = workspace {
                let p = PathBuf::from(raw);
                crate::transport::validate_bot_workspace_dir(&p)?;
                Some(Some(p))
            } else {
                None
            };
            let system_prompt = if clear_prompt {
                Some(String::new())
            } else if let Some(p) = prompt {
                Some(p)
            } else if let Some(path) = prompt_file {
                Some(read_utf8_prompt_file(Path::new(&path))?)
            } else {
                None
            };
            let avatar = if clear_avatar {
                Some(None)
            } else {
                avatar.map(|a| {
                    let trimmed = a.trim().to_owned();
                    (!trimmed.is_empty()).then_some(trimmed)
                })
            };
            let color = if clear_color {
                Some(None)
            } else if let Some(raw) = color {
                Some(Some(parse_u8_flag("--color", &raw)?))
            } else {
                None
            };
            let name = match name {
                Some(raw) => {
                    let trimmed = raw.trim().to_owned();
                    if trimmed.is_empty() {
                        return Err("--name cannot be empty".to_owned());
                    }
                    Some(trimmed)
                }
                None => None,
            };
            let backend = match backend {
                Some(raw) => Some(parse_strict_backend(&raw)?),
                None => None,
            };
            let memory_enabled = match memory {
                Some(raw) => Some(parse_bool_flag("--memory", &raw)?),
                None => None,
            };
            Ok(BotCliAction::Update {
                req: crate::types::BotUpdateRequest {
                    id,
                    name,
                    backend,
                    workspace_dir,
                    system_prompt,
                    avatar,
                    color,
                    memory_enabled,
                },
                discovery: discovery.map(PathBuf::from).or_else(resolve_cli_discovery_path),
            })
        }
        other => Err(format!(
            "unknown bot subcommand '{other}': expected list, get, create, or update"
        )),
    }
}

/// 通过 `winc-aded` / 内嵌已鉴权本地 IPC 管理 Bot（`list` / `get` / `create` / `update`）。
///
/// # Errors
///
/// 参数无效、未找到运行中的 `winc-ade` / `winc-aded`、连接失败或运行时拒收命令时返回错误。
pub fn run_bot_cli(args: &[String]) -> Result<String, String> {
    let action = parse_bot_cli_args(args)?;
    let (cmd_opt, expected_id, expected_create, discovery_path, get_id) = match action {
        BotCliAction::Help => return Ok(bot_cli_help_json()),
        BotCliAction::List { discovery } => (None, None, None, discovery, None),
        BotCliAction::Get { id, discovery } => (None, None, None, discovery, Some(id)),
        BotCliAction::Create { req, discovery } => {
            let match_key = (req.name.clone(), req.backend);
            (
                Some(RuntimeCommand::CreateBot(req)),
                None,
                Some(match_key),
                discovery,
                None,
            )
        }
        BotCliAction::Update { req, discovery } => {
            let id = req.id.clone();
            (
                Some(RuntimeCommand::UpdateBot(req)),
                Some(id),
                None,
                discovery,
                None,
            )
        }
    };

    let discovery =
        discovery_path.ok_or_else(|| "cannot resolve winc-aded.json path".to_owned())?;
    let mut transport = IpcTransport::connect_from_discovery(&discovery, || {}).map_err(|e| {
        format!(
            "failed to connect to winc-aded ({}): {e}",
            discovery.display()
        )
    })?;

    if cmd_opt.is_none() {
        let snap = transport.snapshot();
        transport.shutdown();
        if let Some(id) = get_id {
            let rec = snap
                .bots
                .iter()
                .find(|b| b.id == id)
                .ok_or_else(|| format!("bot not found: {id}"))?;
            return Ok(encode_bot_cli_json(rec).write(0));
        }
        let items: Vec<Json> = snap.bots.iter().map(encode_bot_cli_json).collect();
        return Ok(Json::Array(items).write(0));
    }

    let cmd = cmd_opt.ok_or_else(|| "missing bot command".to_owned())?;
    transport
        .send(cmd)
        .map_err(|e| format!("failed to send bot command: {e}"))?;

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        for ev in transport.drain_events() {
            match ev {
                RuntimeEvent::BotUpdated(rec) => {
                    if expected_id.as_deref().is_some_and(|id| rec.id != id) {
                        continue;
                    }
                    if let Some((ref name, backend)) = expected_create
                        && (rec.name != *name || rec.backend != backend)
                    {
                        continue;
                    }
                    transport.shutdown();
                    return Ok(encode_bot_cli_json(&rec).write(0));
                }
                RuntimeEvent::Error(err) => {
                    transport.shutdown();
                    return Err(format!("bot command rejected: {err}"));
                }
                _ => {}
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    transport.shutdown();
    Err("timed out waiting for winc-aded bot acknowledgement".to_owned())
}

/// 只读查询当前 Winc ADE 已登记项目与工作树列表，返回 JSON 字符串。
///
/// 支持参数：
/// - `--discovery <path>`：覆盖默认的 `winc-aded.json` 发现文件路径；
/// - `--refresh`：向服务端发送 `ListWorktrees` 并短暂等待缓存刷新后再输出。
///
/// # Errors
///
/// 参数无效、未找到运行中的 `winc-ade` / `winc-aded` 或连接失败时返回错误描述。
pub fn run_workspaces_cli(args: &[String]) -> Result<String, String> {
    let mut discovery_override: Option<PathBuf> = None;
    let mut refresh = false;

    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--discovery" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --discovery".to_owned())?;
                discovery_override = Some(PathBuf::from(val));
            }
            "--refresh" => refresh = true,
            other => return Err(format!("unknown workspaces argument: {other}")),
        }
    }

    let discovery = discovery_override
        .or_else(resolve_cli_discovery_path)
        .ok_or_else(|| "could not resolve krabo-ipc discovery path".to_owned())?;
    let mut transport = IpcTransport::connect_from_discovery(&discovery, || {}).map_err(|e| {
        format!(
            "failed to connect to winc-aded via {}: {e}",
            discovery.display()
        )
    })?;

    if refresh {
        let initial = transport.snapshot();
        let repos: Vec<PathBuf> = initial.projects.iter().map(|p| p.root.clone()).collect();
        for repo in &repos {
            let _ = transport.send(RuntimeCommand::ListWorktrees { repo: repo.clone() });
        }
        let mut pending = repos.len();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while pending > 0 && std::time::Instant::now() < deadline {
            for ev in transport.drain_events() {
                if matches!(ev, RuntimeEvent::WorktreesUpdated { .. }) {
                    pending = pending.saturating_sub(1);
                }
            }
            if pending > 0 {
                thread::sleep(Duration::from_millis(25));
            }
        }
    }

    let snap = transport.snapshot();
    transport.shutdown();

    let projects: Vec<Json> = snap
        .projects
        .iter()
        .map(|proj| {
            let visible_set = snap.visible_worktrees.get(&proj.root);
            let wts: Vec<Json> = if let Some(list) =
                snap.worktrees.get(&proj.root).filter(|v| !v.is_empty())
            {
                list.iter()
                    .map(|wt| {
                        let visible = visible_set.is_some_and(|v| v.iter().any(|p| p == &wt.path));
                        let mut fields = vec![
                            ("path", Json::String(wt.path.to_string_lossy().into_owned())),
                            ("isMain", Json::Bool(wt.path == proj.root)),
                            ("visible", Json::Bool(visible)),
                        ];
                        if let Some(branch) = &wt.branch {
                            fields.push(("branch", Json::String(branch.clone())));
                        }
                        Json::object(fields)
                    })
                    .collect()
            } else if let Some(vis) = visible_set.filter(|v| !v.is_empty()) {
                vis.iter()
                    .map(|path| {
                        Json::object([
                            ("path", Json::String(path.to_string_lossy().into_owned())),
                            ("isMain", Json::Bool(path == &proj.root)),
                            ("visible", Json::Bool(true)),
                        ])
                    })
                    .collect()
            } else {
                vec![Json::object([
                    (
                        "path",
                        Json::String(proj.root.to_string_lossy().into_owned()),
                    ),
                    ("isMain", Json::Bool(true)),
                    ("visible", Json::Bool(true)),
                ])]
            };
            let mut project_fields = vec![
                ("name", Json::String(proj.name.clone())),
                (
                    "root",
                    Json::String(proj.root.to_string_lossy().into_owned()),
                ),
                ("worktrees", Json::Array(wts)),
            ];
            if let Some(backend) = proj.backend {
                project_fields.push(("defaultBackend", Json::String(backend.key().to_owned())));
            }
            Json::object(project_fields)
        })
        .collect();

    let mut root = Vec::new();
    if let Some(p) = &snap.ui.selected_project {
        root.push((
            "selectedProject",
            Json::String(p.to_string_lossy().into_owned()),
        ));
    }
    if let Some(w) = &snap.ui.selected_worktree {
        root.push((
            "selectedWorktree",
            Json::String(w.to_string_lossy().into_owned()),
        ));
    }
    root.push(("projects", Json::Array(projects)));
    Ok(Json::object(root).write(0))
}

/// 同进程内嵌回环 IPC 监听句柄。
///
/// 与 [`DaemonServer`] 共用同一套 Bearer Token 握手和 JSONL 协议，但直接桥接到当前
/// 进程内的 [`InProcessTransport`]，不额外启动 `winc-aded` 子进程。`Drop` 时自动停监听
/// 并仅在 PID 归属本进程时删除 `winc-aded.json`，不会关闭宿主进程内运行时。
pub struct EmbeddedIpcHandle {
    addr: SocketAddr,
    token: String,
    discovery_path: Option<PathBuf>,
    stop: Arc<AtomicBool>,
    accept_join: Option<JoinHandle<()>>,
    pump_join: Option<JoinHandle<()>>,
}

impl EmbeddedIpcHandle {
    /// 启动内嵌回环 IPC 监听线程并返回控制句柄。
    ///
    /// # Errors
    ///
    /// 绑定本地回环端口、写入发现文件或创建后台线程失败时返回 I/O 错误。
    pub(crate) fn start(
        bridge: crate::transport::InProcessIpcBridge,
        discovery_path: Option<PathBuf>,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let token = generate_token();
        let pid = std::process::id();
        if let Some(path) = &discovery_path {
            write_discovery_atomic(
                path,
                &DiscoveryRecord {
                    version: DISCOVERY_VERSION,
                    port: addr.port(),
                    token: token.clone(),
                    pid,
                },
            )?;
        }

        let stop = Arc::new(AtomicBool::new(false));
        let clients: ClientList = Arc::new(Mutex::new(Vec::new()));
        let event_rx = bridge.subscribe();
        let bridge = Arc::new(bridge);

        let pump_stop = Arc::clone(&stop);
        let pump_clients = Arc::clone(&clients);
        let pump_bridge = Arc::clone(&bridge);
        let pump_join = thread::Builder::new()
            .name("winc-ade-ipc-pump".into())
            .spawn(move || {
                while !pump_stop.load(Ordering::Acquire) {
                    match event_rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(first) => {
                            let mut events = vec![first];
                            while let Ok(ev) = event_rx.try_recv() {
                                events.push(ev);
                            }
                            let mut lines: Vec<String> = events
                                .iter()
                                .map(|ev| encode_server_message(&ServerMessage::Event(ev.clone())))
                                .collect();
                            lines.push(encode_server_message(&ServerMessage::Snapshot(
                                pump_bridge.snapshot(),
                            )));
                            broadcast_lines(&pump_clients, &lines);
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })?;

        let accept_stop = Arc::clone(&stop);
        let accept_token = token.clone();
        let accept_clients = Arc::clone(&clients);
        let accept_bridge = Arc::clone(&bridge);
        let accept_join = thread::Builder::new()
            .name("winc-ade-ipc-accept".into())
            .spawn(move || {
                while !accept_stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_nodelay(true);
                            let token = accept_token.clone();
                            let bridge = Arc::clone(&accept_bridge);
                            let clients = Arc::clone(&accept_clients);
                            let stop = Arc::clone(&accept_stop);
                            if let Err(err) = thread::Builder::new()
                                .name("winc-ade-ipc-client".into())
                                .spawn(move || {
                                    handle_embedded_client(stream, token, bridge, clients, stop);
                                })
                            {
                                eprintln!("winc-ade-ipc: failed to spawn client thread: {err}");
                            }
                        }
                        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(20));
                        }
                        Err(_) => break,
                    }
                }
            })?;

        Ok(Self {
            addr,
            token,
            discovery_path,
            stop,
            accept_join: Some(accept_join),
            pump_join: Some(pump_join),
        })
    }

    /// 返回当前回环监听地址。
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// 返回当前鉴权令牌。
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// 返回发现文件路径（若已配置）。
    #[must_use]
    pub fn discovery_path(&self) -> Option<&std::path::Path> {
        self.discovery_path.as_deref()
    }

    /// 停止内嵌监听并清理归属本进程的发现文件。
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
        if let Some(join) = self.accept_join.take() {
            let _ = join.join();
        }
        if let Some(join) = self.pump_join.take() {
            let _ = join.join();
        }
        if let Some(path) = &self.discovery_path {
            remove_discovery_if_owned(path, std::process::id(), &self.token, self.addr.port());
        }
    }
}

impl Drop for EmbeddedIpcHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn handle_embedded_client(
    mut stream: TcpStream,
    expected_token: String,
    bridge: Arc<crate::transport::InProcessIpcBridge>,
    clients: ClientList,
    stop: Arc<AtomicBool>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let Ok(reader_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(reader_stream);
    let mut buf = Vec::new();

    let Ok(Some(first)) = read_bounded_line(&mut reader, &mut buf, None) else {
        return;
    };
    match decode_client_message(&first) {
        Ok(ClientMessage::Hello { token }) if constant_time_eq(&token, &expected_token) => {}
        _ => {
            let _ = write_line(
                &mut stream,
                &encode_server_message(&ServerMessage::Error("unauthorized".to_owned())),
            );
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    }
    let _ = reader.get_ref().set_read_timeout(Some(IPC_READ_POLL));

    let snapshot = bridge.snapshot();
    if write_line(
        &mut stream,
        &encode_server_message(&ServerMessage::Welcome { snapshot }),
    )
    .is_err()
    {
        return;
    }
    let client_id = CLIENT_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let _guard = ClientGuard {
        id: client_id,
        clients: Arc::clone(&clients),
    };
    if let Ok(writer_clone) = stream.try_clone()
        && let Ok(mut list) = clients.lock()
    {
        list.push((client_id, writer_clone));
    }

    while let Ok(Some(line)) = read_bounded_line(&mut reader, &mut buf, Some(&stop)) {
        match decode_client_message(&line) {
            Ok(ClientMessage::Command(RuntimeCommand::Shutdown)) | Ok(ClientMessage::Shutdown) => {
                // 内嵌模式下拒绝外部关闭请求，避免误杀宿主 GUI 运行时。
                let _ = write_line(
                    &mut stream,
                    &encode_server_message(&ServerMessage::Error(
                        "embedded ipc ignores shutdown".to_owned(),
                    )),
                );
            }
            Ok(ClientMessage::Command(cmd)) => {
                if let Err(err) = bridge.send(cmd) {
                    let _ = write_line(
                        &mut stream,
                        &encode_server_message(&ServerMessage::Error(err.to_string())),
                    );
                }
            }
            Ok(ClientMessage::Ping) => {
                let _ = write_line(&mut stream, &encode_server_message(&ServerMessage::Pong));
            }
            Ok(ClientMessage::Hello { .. }) => {}
            Err(err) => {
                let _ = write_line(
                    &mut stream,
                    &encode_server_message(&ServerMessage::Error(err)),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::DefaultProviderFactory;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "winc-aded-ipc-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn daemon_rejects_bad_token_persists_state_and_survives_client_detach() {
        let dir = temp_dir("roundtrip");
        let state_path = dir.join("ade-state.json");
        let discovery_path = dir.join("winc-aded.json");

        let server = DaemonServer::bind(
            RuntimeConfig {
                state_path: Some(state_path.clone()),
                ..RuntimeConfig::default()
            },
            Some(discovery_path.clone()),
            Arc::new(DefaultProviderFactory),
        )
        .expect("bind daemon");
        let handle = server.spawn().expect("spawn daemon");
        assert!(discovery_path.is_file());

        // 错误令牌必须被拒绝。
        let bad = IpcTransport::connect(handle.local_addr(), "wrong-token", || {});
        assert!(bad.is_err());

        // 第一个客户端连接、写入项目与偏好，然后正常断开（不关闭守护进程）。
        {
            let mut client1 =
                IpcTransport::connect_from_discovery(&discovery_path, || {}).expect("client1");
            client1
                .send(RuntimeCommand::AddProject {
                    root: dir.clone(),
                    name: Some("Demo".to_owned()),
                })
                .expect("send add project");
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while client1.snapshot().projects.is_empty() && std::time::Instant::now() < deadline {
                let _ = client1.drain_events();
                thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(client1.snapshot().projects.len(), 1);
            assert_eq!(client1.snapshot().projects[0].name, "Demo");
            client1.shutdown();
        }

        // 第二个客户端重连后仍可读取守护进程内存与持久化状态。
        let mut client2 =
            IpcTransport::connect_from_discovery(&discovery_path, || {}).expect("client2");
        assert_eq!(client2.snapshot().projects.len(), 1);
        assert_eq!(client2.snapshot().projects[0].name, "Demo");
        client2.shutdown_daemon();

        // 优雅退出后应清理发现文件并保留 ade-state.json。
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while discovery_path.exists() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(15));
        }
        assert!(!discovery_path.exists());
        assert!(state_path.is_file());
        drop(handle);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn embedded_ipc_bridges_in_process_ignores_shutdown_and_cleans_discovery() {
        let dir = temp_dir("embedded");
        let state_path = dir.join("ade-state.json");
        let discovery_path = dir.join("winc-aded.json");

        let mut owner = crate::RuntimeClient::start_with_factory(
            RuntimeConfig {
                state_path: Some(state_path),
                ..RuntimeConfig::default()
            },
            Arc::new(DefaultProviderFactory),
            || {},
        );
        let mut embedded = owner
            .start_embedded_ipc(Some(discovery_path.clone()))
            .expect("start embedded ipc");
        assert!(discovery_path.is_file());

        let rec = read_discovery(&discovery_path).expect("read discovery");
        assert_eq!(rec.pid, std::process::id());
        assert_eq!(rec.port, embedded.local_addr().port());
        assert_eq!(rec.token, embedded.token());

        // 外部客户端连接并发送命令：宿主进程内客户端与外部 IPC 客户端都能收到更新。
        let mut ext =
            IpcTransport::connect_from_discovery(&discovery_path, || {}).expect("connect ext");
        ext.send(RuntimeCommand::AddProject {
            root: dir.clone(),
            name: Some("Embedded".to_owned()),
        })
        .expect("send add project");

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while (ext.snapshot().projects.is_empty() || owner.snapshot().projects.is_empty())
            && std::time::Instant::now() < deadline
        {
            let _ = ext.drain_events();
            let _ = owner.drain_events();
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(owner.snapshot().projects.len(), 1);
        assert_eq!(owner.snapshot().projects[0].name, "Embedded");
        assert_eq!(ext.snapshot().projects.len(), 1);

        // 内嵌模式拒绝外部 Shutdown，宿主运行时保持可用。
        ext.send(RuntimeCommand::Shutdown)
            .expect("send shutdown command");
        let mut saw_error = false;
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while !saw_error && std::time::Instant::now() < deadline {
            for ev in ext.drain_events() {
                if matches!(ev, RuntimeEvent::Error(RuntimeError::Provider(msg)) if msg.contains("ignores shutdown"))
                {
                    saw_error = true;
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_error, "expected embedded ipc to reject shutdown");
        ext.shutdown();
        assert!(owner.is_connected());

        // 停止内嵌监听后删除发现文件，宿主进程内运行时仍然存活。
        embedded.stop();
        assert!(!discovery_path.exists());
        assert!(owner.is_connected());
        owner.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_dispatch_cli_args_supports_optional_flags_and_validates_permissions() {
        let full: Vec<String> = [
            "--repo",
            "/repo/demo",
            "--branch",
            "feat/x",
            "--brief",
            "do work",
            "--agent",
            "antigravity",
            "--from-bot",
            "bot-2",
            "--worktree",
            "/repo/wt",
            "--model",
            "gemini-2.5-pro",
            "--effort",
            "high",
            "--permissions",
            "skip",
            "--discovery",
            "/tmp/d.json",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let (req, disc) = parse_dispatch_cli_args(&full).expect("parse full args");
        assert_eq!(req.model.as_deref(), Some("gemini-2.5-pro"));
        assert_eq!(req.effort.as_deref(), Some("high"));
        assert_eq!(req.permissions.as_deref(), Some("skip"));
        assert_eq!(disc, Some(PathBuf::from("/tmp/d.json")));

        // Backward compatible with old commands missing new flags.
        let legacy: Vec<String> = ["--repo", "/repo", "--branch", "b", "--brief", "hi"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let (req_old, _) = parse_dispatch_cli_args(&legacy).expect("parse legacy args");
        assert_eq!(req_old.model, None);
        assert_eq!(req_old.effort, None);
        assert_eq!(req_old.permissions, None);

        // Invalid --permissions value yields a clear error.
        let bad: Vec<String> = [
            "--repo",
            "/repo",
            "--branch",
            "b",
            "--brief",
            "hi",
            "--permissions",
            "yolo",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let err = parse_dispatch_cli_args(&bad).expect_err("should reject invalid permissions");
        assert!(err.contains("--permissions"), "error was: {err}");
        assert!(err.contains("yolo"), "error was: {err}");
        assert!(err.contains("ask, auto, full, or skip"), "error was: {err}");
    }

    #[test]
    fn parse_dispatch_cli_args_rejects_fallback_and_omits_default_agent() {
        let fb_args: Vec<String> = [
            "--repo",
            "/repo/demo",
            "--branch",
            "feat/fb",
            "--brief",
            "do work",
            "--agent",
            "codex",
            "--fallback",
            "claude,antigravity",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let err = parse_dispatch_cli_args(&fb_args).expect_err("fallback must be rejected");
        assert!(err.contains("--fallback"), "err: {err}");

        let bad_agent: Vec<String> = [
            "--repo",
            "/repo/demo",
            "--branch",
            "feat/bad",
            "--brief",
            "do work",
            "--agent",
            "unknown-cli",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let err = parse_dispatch_cli_args(&bad_agent).expect_err("invalid agent must be rejected");
        assert!(err.contains("unknown-cli"), "err: {err}");

        let omitted: Vec<String> = [
            "--repo",
            "/repo/demo",
            "--branch",
            "feat/default",
            "--brief",
            "do work",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let (req, _) = parse_dispatch_cli_args(&omitted).expect("omitted agent should parse");
        assert_eq!(req.backend, None);
        assert!(req.fallback_backends.is_empty());
    }

    #[test]
    fn parse_dispatch_cli_args_supports_base_and_brief_file_utf8() {
        let dir = temp_dir("brief-file");
        let brief_path = dir.join("task.md");
        let content = "\u{feff}第一行：实现 --base\n第二行：中文 UTF-8 验收";
        fs::write(&brief_path, content).expect("write brief file");

        let args: Vec<String> = [
            "--repo",
            "/repo/demo",
            "--branch",
            "feat/dx",
            "--base",
            "winc-ade",
            "--brief-file",
            brief_path.to_str().unwrap(),
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let (req, _) = parse_dispatch_cli_args(&args).expect("parse brief-file args");
        assert_eq!(req.base_ref.as_deref(), Some("winc-ade"));
        assert_eq!(req.brief, "第一行：实现 --base\n第二行：中文 UTF-8 验收");

        // --brief 与 --brief-file 互斥
        let conflict: Vec<String> = [
            "--repo",
            "/repo/demo",
            "--branch",
            "feat/dx",
            "--brief",
            "inline",
            "--brief-file",
            brief_path.to_str().unwrap(),
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let err = parse_dispatch_cli_args(&conflict).expect_err("should reject conflict");
        assert!(err.contains("both --brief and --brief-file"), "err: {err}");

        // 文件缺失报错
        let missing_path = dir.join("missing.md");
        let missing: Vec<String> = [
            "--repo",
            "/repo/demo",
            "--branch",
            "feat/dx",
            "--brief-file",
            missing_path.to_str().unwrap(),
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let err = parse_dispatch_cli_args(&missing).expect_err("should reject missing file");
        assert!(err.contains("--brief-file"), "err: {err}");

        // 空文件报错
        let empty_path = dir.join("empty.md");
        fs::write(&empty_path, "  \n\t").expect("write empty file");
        let empty: Vec<String> = [
            "--repo",
            "/repo/demo",
            "--branch",
            "feat/dx",
            "--brief-file",
            empty_path.to_str().unwrap(),
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let err = parse_dispatch_cli_args(&empty).expect_err("should reject empty file");
        assert!(err.contains("empty"), "err: {err}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_dispatch_status_json_handles_all_single_and_missing() {
        let records = vec![
            crate::types::DispatchRecord {
                id: "dispatch-1".to_owned(),
                repo: PathBuf::from("/repo/demo"),
                branch: "feat/a".to_owned(),
                base_ref: Some("winc-ade".to_owned()),
                worktree: PathBuf::from("/repo/demo.worktrees/a"),
                backend: winc_agent::Backend::Codex,
                brief: "a".to_owned(),
                from_bot: Some("bot-2".to_owned()),
                model: None,
                effort: None,
                permissions: None,
                fallback_backends: Vec::new(),
                session_id: "session-1".to_owned(),
                status: crate::types::DispatchStatus::Running,
                summary: None,
                error_code: None,
                retry_at: None,
                requested_backend: None,
                fallback_reason: None,
                created_at: 100,
                updated_at: 101,
            },
            crate::types::DispatchRecord {
                id: "dispatch-2".to_owned(),
                repo: PathBuf::from("/repo/demo"),
                branch: "feat/b".to_owned(),
                base_ref: None,
                worktree: PathBuf::from("/repo/demo.worktrees/b"),
                backend: winc_agent::Backend::Claude,
                brief: "b".to_owned(),
                from_bot: None,
                model: None,
                effort: None,
                permissions: None,
                fallback_backends: Vec::new(),
                session_id: "session-2".to_owned(),
                status: crate::types::DispatchStatus::Completed,
                summary: Some("已完成".to_owned()),
                error_code: None,
                retry_at: None,
                requested_backend: None,
                fallback_reason: None,
                created_at: 200,
                updated_at: 210,
            },
        ];

        // 全部列表
        let all_raw = format_dispatch_status_json(&records, None).expect("all status json");
        let all_json = Json::parse(&all_raw).expect("parse all json");
        let arr = all_json
            .get("dispatches")
            .and_then(Json::as_array)
            .expect("dispatches array");
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0].get("id").and_then(Json::as_str), Some("dispatch-1"));
        assert_eq!(
            arr[0].get("baseRef").and_then(Json::as_str),
            Some("winc-ade")
        );
        assert_eq!(arr[1].get("summary").and_then(Json::as_str), Some("已完成"));

        // 单条查询
        let one_raw =
            format_dispatch_status_json(&records, Some("dispatch-2")).expect("single status json");
        let one_json = Json::parse(&one_raw).expect("parse single json");
        assert_eq!(
            one_json.get("status").and_then(Json::as_str),
            Some("completed")
        );
        assert_eq!(
            one_json.get("backend").and_then(Json::as_str),
            Some("claude")
        );

        // 不存在 ID
        let err = format_dispatch_status_json(&records, Some("dispatch-999"))
            .expect_err("missing id should error");
        assert!(err.contains("dispatch-999"), "err: {err}");
    }

    fn sample_dispatch_record(
        status: crate::types::DispatchStatus,
    ) -> crate::types::DispatchRecord {
        crate::types::DispatchRecord {
            id: "dispatch-42".to_owned(),
            repo: PathBuf::from("/repo/demo"),
            branch: "feat/cancel-retry".to_owned(),
            base_ref: Some("winc-ade".to_owned()),
            worktree: PathBuf::from("/repo/demo.worktrees/cancel-retry"),
            backend: winc_agent::Backend::Codex,
            brief: "fix bug".to_owned(),
            from_bot: Some("bot-2".to_owned()),
            model: Some("gpt-5".to_owned()),
            effort: Some("high".to_owned()),
            permissions: Some("auto".to_owned()),
            fallback_backends: vec![winc_agent::Backend::Claude],
            session_id: "session-42".to_owned(),
            status,
            summary: None,
            error_code: None,
            retry_at: None,
            requested_backend: None,
            fallback_reason: None,
            created_at: 100,
            updated_at: 101,
        }
    }

    #[test]
    fn parse_dispatch_cancel_cli_args_validates_id_and_extra_args() {
        let missing = parse_dispatch_cancel_cli_args(&[]).expect_err("missing id should fail");
        assert!(missing.contains("missing dispatch id"), "err: {missing}");

        let extra: Vec<String> = ["d1", "d2"].into_iter().map(str::to_owned).collect();
        let err = parse_dispatch_cancel_cli_args(&extra).expect_err("extra arg should fail");
        assert!(err.contains("d2"), "err: {err}");

        let unknown: Vec<String> = ["--foo", "bar"].into_iter().map(str::to_owned).collect();
        let err = parse_dispatch_cancel_cli_args(&unknown).expect_err("unknown flag should fail");
        assert!(err.contains("--foo"), "err: {err}");

        let ok: Vec<String> = ["dispatch-1", "--discovery", "/tmp/winc-aded.json"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let (id, discovery) = parse_dispatch_cancel_cli_args(&ok).expect("valid cancel args");
        assert_eq!(id, "dispatch-1");
        assert_eq!(discovery, Some(PathBuf::from("/tmp/winc-aded.json")));
    }

    #[test]
    fn parse_dispatch_retry_cli_args_validates_overrides_and_permissions() {
        let missing = parse_dispatch_retry_cli_args(&[]).expect_err("missing id should fail");
        assert!(missing.contains("missing dispatch id"), "err: {missing}");

        let bad_perm: Vec<String> = ["dispatch-1", "--permissions", "yolo"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let err =
            parse_dispatch_retry_cli_args(&bad_perm).expect_err("invalid permissions should fail");
        assert!(err.contains("invalid --permissions"), "err: {err}");

        let ok: Vec<String> = [
            "dispatch-1",
            "--backend",
            "claude",
            "--model",
            "sonnet",
            "--effort",
            "medium",
            "--permissions",
            "skip",
            "--discovery",
            "/tmp/winc-aded.json",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let (id, overrides, discovery) =
            parse_dispatch_retry_cli_args(&ok).expect("valid retry args");
        assert_eq!(id, "dispatch-1");
        assert_eq!(overrides.backend, Some(winc_agent::Backend::Claude));
        assert_eq!(overrides.model.as_deref(), Some("sonnet"));
        assert_eq!(overrides.effort.as_deref(), Some("medium"));
        assert_eq!(overrides.permissions.as_deref(), Some("skip"));
        assert_eq!(discovery, Some(PathBuf::from("/tmp/winc-aded.json")));
    }

    #[test]
    fn dispatch_cancel_and_retry_status_guards_enforce_state_machine() {
        // cancel allows Queued / Running, rejects Completed / Failed
        validate_dispatch_cancelable(&sample_dispatch_record(
            crate::types::DispatchStatus::Queued,
        ))
        .expect("queued should be cancelable");
        validate_dispatch_cancelable(&sample_dispatch_record(
            crate::types::DispatchStatus::Running,
        ))
        .expect("running should be cancelable");
        assert!(
            validate_dispatch_cancelable(&sample_dispatch_record(
                crate::types::DispatchStatus::Completed
            ))
            .is_err()
        );
        assert!(
            validate_dispatch_cancelable(&sample_dispatch_record(
                crate::types::DispatchStatus::Failed
            ))
            .is_err()
        );

        // retry rejects Queued / Running / Completed
        for status in [
            crate::types::DispatchStatus::Queued,
            crate::types::DispatchStatus::Running,
            crate::types::DispatchStatus::Completed,
        ] {
            let err = build_dispatch_retry_request(
                &sample_dispatch_record(status),
                DispatchRetryOverrides::default(),
                winc_agent::Backend::Codex,
            )
            .expect_err("non-failed status should not be retryable");
            assert!(err.contains("only 'failed'"), "err: {err}");
        }

        // retry rejects overriding backend to a non-default client
        let failed = sample_dispatch_record(crate::types::DispatchStatus::Failed);
        let err = build_dispatch_retry_request(
            &failed,
            DispatchRetryOverrides {
                backend: Some(winc_agent::Backend::Antigravity),
                ..DispatchRetryOverrides::default()
            },
            winc_agent::Backend::Codex,
        )
        .expect_err("non-default retry backend should be rejected");
        assert!(err.contains("not allowed"), "err: {err}");
        assert!(err.contains("codex"), "err: {err}");

        // retry accepts Failed with default/omitted backend and clears fallback_backends
        let req = build_dispatch_retry_request(
            &failed,
            DispatchRetryOverrides {
                backend: Some(winc_agent::Backend::Codex),
                model: None,
                effort: Some("low".to_owned()),
                permissions: Some("full".to_owned()),
            },
            winc_agent::Backend::Codex,
        )
        .expect("failed record should be retryable");
        assert_eq!(req.repo, failed.repo);
        assert_eq!(req.branch, failed.branch);
        assert_eq!(req.base_ref, failed.base_ref);
        assert_eq!(req.worktree_path, Some(failed.worktree));
        assert_eq!(req.brief, failed.brief);
        assert_eq!(req.from_bot, failed.from_bot);
        assert!(req.fallback_backends.is_empty());
        assert_eq!(req.backend, Some(winc_agent::Backend::Codex));
        assert_eq!(req.model, failed.model);
        assert_eq!(req.effort.as_deref(), Some("low"));
        assert_eq!(req.permissions.as_deref(), Some("full"));
    }

    fn loopback_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let client = TcpStream::connect(addr).expect("connect client");
        let (server, _) = listener.accept().expect("accept server");
        client.set_nodelay(true).expect("client nodelay");
        server.set_nodelay(true).expect("server nodelay");
        (client, server)
    }

    #[test]
    fn heartbeat_resets_missed_pongs_on_pong_and_stays_alive() {
        let (client, mut server) = loopback_pair();
        let writer = Arc::new(Mutex::new(client));
        let events: Arc<Mutex<VecDeque<RuntimeEvent>>> = Arc::new(Mutex::new(VecDeque::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let missed_pongs = Arc::new(AtomicUsize::new(2));
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});

        let hb_writer = Arc::clone(&writer);
        let hb_events = Arc::clone(&events);
        let hb_closed = Arc::clone(&closed);
        let hb_missed = Arc::clone(&missed_pongs);
        let hb_wake = Arc::clone(&wake);
        let hb_join = thread::spawn(move || {
            run_heartbeat_loop(
                hb_writer,
                hb_events,
                hb_closed,
                hb_missed,
                hb_wake,
                HeartbeatConfig {
                    interval: Duration::from_millis(20),
                    max_misses: IPC_HEARTBEAT_MAX_MISSES,
                    sleep_slice: Duration::from_millis(5),
                },
            );
        });

        let mut reader = BufReader::new(server.try_clone().expect("clone server"));
        server
            .set_read_timeout(Some(Duration::from_secs(1)))
            .expect("server read timeout");
        let mut buf = Vec::new();
        let line = read_bounded_line(&mut reader, &mut buf, None)
            .expect("read ping")
            .expect("ping frame");
        assert!(matches!(
            decode_client_message(&line),
            Ok(ClientMessage::Ping)
        ));

        // 模拟收到 Pong 后清零 missed_pongs（与 rx 线程行为一致）。
        write_line(&mut server, &encode_server_message(&ServerMessage::Pong)).expect("send pong");
        missed_pongs.store(0, Ordering::Release);

        // 等待下一轮心跳继续发出且连接保持存活。
        let line2 = read_bounded_line(&mut reader, &mut buf, None)
            .expect("read second ping")
            .expect("second ping frame");
        assert!(matches!(
            decode_client_message(&line2),
            Ok(ClientMessage::Ping)
        ));
        assert!(!closed.load(Ordering::Acquire));
        assert!(events.lock().expect("lock events").is_empty());

        closed.store(true, Ordering::Release);
        hb_join.join().expect("join heartbeat thread");
    }

    #[test]
    fn heartbeat_disconnects_and_emits_error_after_max_missed_pongs() {
        let (client, server) = loopback_pair();
        server
            .set_read_timeout(Some(Duration::from_secs(1)))
            .expect("server read timeout");
        let writer = Arc::new(Mutex::new(client));
        let events: Arc<Mutex<VecDeque<RuntimeEvent>>> = Arc::new(Mutex::new(VecDeque::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let missed_pongs = Arc::new(AtomicUsize::new(0));
        let woken = Arc::new(AtomicBool::new(false));
        let woken_cb = Arc::clone(&woken);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            woken_cb.store(true, Ordering::Release);
        });

        let hb_join = thread::spawn({
            let writer = Arc::clone(&writer);
            let events = Arc::clone(&events);
            let closed = Arc::clone(&closed);
            let missed_pongs = Arc::clone(&missed_pongs);
            let wake = Arc::clone(&wake);
            move || {
                run_heartbeat_loop(
                    writer,
                    events,
                    closed,
                    missed_pongs,
                    wake,
                    HeartbeatConfig {
                        interval: Duration::from_millis(20),
                        max_misses: IPC_HEARTBEAT_MAX_MISSES,
                        sleep_slice: Duration::from_millis(5),
                    },
                );
            }
        });

        // 服务端不回复任何 Pong，连续 3 次探测后应触发断线并推入错误事件。
        hb_join.join().expect("heartbeat should exit on timeout");
        assert!(closed.load(Ordering::Acquire));
        assert!(woken.load(Ordering::Acquire));
        assert_eq!(
            missed_pongs.load(Ordering::Acquire),
            IPC_HEARTBEAT_MAX_MISSES
        );
        let drained: Vec<RuntimeEvent> = events.lock().expect("lock events").drain(..).collect();
        assert_eq!(
            drained,
            vec![RuntimeEvent::Error(RuntimeError::Disconnected)]
        );
    }

    #[test]
    fn parse_item_cli_args_covers_subcommands_bom_and_mutual_exclusion() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        let dir = std::env::temp_dir().join(format!("winc-ade-item-cli-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let note_path = dir.join("note.md");
        fs::write(&note_path, "\u{feff}审查备注\n第二行").unwrap();

        match parse_item_cli_args(&s(&[
            "add",
            "--from",
            "bot-2",
            "--to",
            "bot-3",
            "--kind",
            "review",
            "--title",
            "审查 Task 16",
            "--worktree",
            "/repo/wt",
            "--branch",
            "feat/item",
            "--note-file",
            note_path.to_str().unwrap(),
        ]))
        .expect("parse item add")
        {
            ItemCliAction::Add { req, .. } => {
                assert_eq!(req.from_bot, "bot-2");
                assert_eq!(req.to_bot, "bot-3");
                assert_eq!(req.kind, crate::types::BotItemKind::Review);
                assert_eq!(req.title, "审查 Task 16");
                assert_eq!(req.worktree, Some(PathBuf::from("/repo/wt")));
                assert_eq!(req.branch.as_deref(), Some("feat/item"));
                assert_eq!(req.note, "审查备注\n第二行");
            }
            other => panic!("unexpected action: {other:?}"),
        }

        let err = parse_item_cli_args(&s(&[
            "add",
            "--from",
            "bot-2",
            "--to",
            "bot-3",
            "--kind",
            "task",
            "--title",
            "x",
            "--note",
            "a",
            "--note-file",
            note_path.to_str().unwrap(),
        ]))
        .expect_err("must reject --note + --note-file");
        assert!(err.contains("--note"));

        match parse_item_cli_args(&s(&["list", "--to", "bot-3", "--status", "open"]))
            .expect("parse item list")
        {
            ItemCliAction::List {
                to_bot,
                from_bot,
                status,
                ..
            } => {
                assert_eq!(to_bot.as_deref(), Some("bot-3"));
                assert_eq!(from_bot, None);
                assert_eq!(status, Some(crate::types::BotItemStatus::Open));
            }
            other => panic!("unexpected action: {other:?}"),
        }

        match parse_item_cli_args(&s(&[
            "reassign",
            "item-1",
            "--to",
            "bot-4",
            "--expected-version",
            "1",
            "--note",
            "转派",
        ]))
        .expect("parse item reassign")
        {
            ItemCliAction::Reassign {
                id,
                to_bot,
                note,
                expected_version,
                ..
            } => {
                assert_eq!(id, "item-1");
                assert_eq!(to_bot, "bot-4");
                assert_eq!(note.as_deref(), Some("转派"));
                assert_eq!(expected_version, 1);
            }
            other => panic!("unexpected action: {other:?}"),
        }

        match parse_item_cli_args(&s(&[
            "done",
            "item-1",
            "--expected-version",
            "2",
            "--verdict",
            "changes_requested",
            "--note",
            "补测试",
        ]))
        .expect("parse item done")
        {
            ItemCliAction::Done {
                id,
                verdict,
                note,
                expected_version,
                ..
            } => {
                assert_eq!(id, "item-1");
                assert_eq!(
                    verdict,
                    Some(crate::types::BotItemVerdict::ChangesRequested)
                );
                assert_eq!(note, "补测试");
                assert_eq!(expected_version, 2);
            }
            other => panic!("unexpected action: {other:?}"),
        }

        let err = parse_item_cli_args(&s(&[
            "reassign",
            "item-1",
            "--to",
            "bot-4",
            "--expected-version",
            "0",
        ]))
        .expect_err("must reject --expected-version 0 for reassign");
        assert!(err.contains("positive integer"));

        let err = parse_item_cli_args(&s(&[
            "done",
            "item-1",
            "--expected-version",
            "0",
            "--note",
            "noop",
        ]))
        .expect_err("must reject --expected-version 0 for done");
        assert!(err.contains("positive integer"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bot_cli_parses_and_rejects_invalid_args() {
        let s = |xs: &[&str]| xs.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();

        // Help returns valid JSON.
        let help = run_bot_cli(&s(&["--help"])).expect("bot --help");
        let parsed = Json::parse(&help).expect("help json");
        assert!(parsed.get("usage").is_some());

        // Unknown / duplicate / missing value / invalid backend / path traversal.
        assert!(parse_bot_cli_args(&s(&["delete", "bot-1"])).is_err());
        assert!(parse_bot_cli_args(&s(&["create", "--unknown", "x"])).is_err());
        assert!(parse_bot_cli_args(&s(&["create", "--name", "a", "--name", "b"])).is_err());
        assert!(parse_bot_cli_args(&s(&["create", "--name"])).is_err());
        assert!(parse_bot_cli_args(&s(&["create", "--name", "a", "--backend", "nope"])).is_err());
        assert!(parse_bot_cli_args(&s(&["get", "../evil"])).is_err());
        assert!(parse_bot_cli_args(&s(&["get", "a/b"])).is_err());
        assert!(
            parse_bot_cli_args(&s(&["create", "--name", "a", "--workspace", "../outside"]))
                .is_err()
        );
        assert!(
            parse_bot_cli_args(&s(&[
                "create",
                "--name",
                "a",
                "--prompt",
                "hi",
                "--prompt-file",
                "f.md"
            ]))
            .is_err()
        );
        assert!(
            parse_bot_cli_args(&s(&[
                "update",
                "bot-1",
                "--avatar",
                "cat",
                "--clear-avatar"
            ]))
            .is_err()
        );

        // UTF-8 prompt file with BOM stripped.
        let dir = std::env::temp_dir().join(format!(
            "winc-ade-bot-cli-parse-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let prompt_path = dir.join("prompt.md");
        fs::write(&prompt_path, "\u{feff}You are helpful.").expect("write bom prompt");
        match parse_bot_cli_args(&s(&[
            "create",
            "--name",
            "Helper",
            "--prompt-file",
            prompt_path.to_str().expect("utf8 path"),
        ]))
        .expect("parse create with bom file")
        {
            BotCliAction::Create { req, .. } => {
                assert_eq!(req.system_prompt, "You are helpful.");
            }
            _ => panic!("expected Create"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bot_cli_ipc_roundtrip_and_concurrent_creates() {
        let dir = std::env::temp_dir().join(format!(
            "winc-ade-bot-cli-ipc-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let state_path = dir.join("ade-state.json");
        let discovery_path = dir.join("winc-aded.json");

        let server = DaemonServer::bind(
            RuntimeConfig {
                state_path: Some(state_path),
                ..RuntimeConfig::default()
            },
            Some(discovery_path.clone()),
            Arc::new(crate::transport::DefaultProviderFactory),
        )
        .expect("bind daemon");
        let handle = server.spawn().expect("spawn daemon");

        let disc = discovery_path.to_str().expect("utf8 path").to_owned();
        let d1 = disc.clone();
        let t1 = thread::spawn(move || {
            run_bot_cli(&[
                "create".to_owned(),
                "--name".to_owned(),
                "Alpha".to_owned(),
                "--backend".to_owned(),
                "codex".to_owned(),
                "--avatar".to_owned(),
                "a".to_owned(),
                "--color".to_owned(),
                "3".to_owned(),
                "--prompt".to_owned(),
                "hi alpha".to_owned(),
                "--discovery".to_owned(),
                d1,
            ])
        });
        let d2 = disc.clone();
        let t2 = thread::spawn(move || {
            run_bot_cli(&[
                "create".to_owned(),
                "--name".to_owned(),
                "Beta".to_owned(),
                "--backend".to_owned(),
                "claude".to_owned(),
                "--memory".to_owned(),
                "false".to_owned(),
                "--discovery".to_owned(),
                d2,
            ])
        });
        let r1 = Json::parse(&t1.join().expect("t1 join").expect("create alpha")).expect("json");
        let r2 = Json::parse(&t2.join().expect("t2 join").expect("create beta")).expect("json");
        let id1 = r1.get("id").and_then(Json::as_str).expect("id1").to_owned();
        let id2 = r2.get("id").and_then(Json::as_str).expect("id2").to_owned();
        assert_ne!(id1, id2);

        let list_json = Json::parse(
            &run_bot_cli(&["list".to_owned(), "--discovery".to_owned(), disc.clone()])
                .expect("list"),
        )
        .expect("list json");
        assert_eq!(list_json.as_array().map(<[Json]>::len), Some(2));

        let got = Json::parse(
            &run_bot_cli(&[
                "get".to_owned(),
                id1.clone(),
                "--discovery".to_owned(),
                disc.clone(),
            ])
            .expect("get"),
        )
        .expect("get json");
        assert_eq!(got.get("name").and_then(Json::as_str), Some("Alpha"));
        assert!(
            run_bot_cli(&[
                "get".to_owned(),
                "bot-999".to_owned(),
                "--discovery".to_owned(),
                disc.clone(),
            ])
            .is_err()
        );

        let updated = Json::parse(
            &run_bot_cli(&[
                "update".to_owned(),
                id1.clone(),
                "--name".to_owned(),
                "Alpha2".to_owned(),
                "--clear-avatar".to_owned(),
                "--clear-color".to_owned(),
                "--clear-prompt".to_owned(),
                "--discovery".to_owned(),
                disc.clone(),
            ])
            .expect("update"),
        )
        .expect("update json");
        assert_eq!(updated.get("name").and_then(Json::as_str), Some("Alpha2"));
        assert!(updated.get("avatar").is_none());
        assert!(updated.get("color").is_none());
        assert_eq!(updated.get("systemPrompt").and_then(Json::as_str), Some(""));
        assert_eq!(
            updated.get("createdAt"),
            got.get("createdAt")
        );

        drop(handle);
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn daemon_bind_rejects_live_discovery_and_replaces_stale_record() {
        let dir = temp_dir("duplicate-bind");
        let path = dir.join("winc-aded.json");
        // A closed local listener supplies an unreachable stale port.
        let stale = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = stale.local_addr().unwrap().port();
        drop(stale);
        write_discovery_atomic(
            &path,
            &DiscoveryRecord {
                version: DISCOVERY_VERSION,
                port,
                token: "stale".into(),
                pid: u32::MAX,
            },
        )
        .unwrap();
        let server = DaemonServer::bind(
            RuntimeConfig::default(),
            Some(path.clone()),
            Arc::new(DefaultProviderFactory),
        )
        .unwrap();
        let before = fs::read(&path).unwrap();
        let duplicate = DaemonServer::bind(
            RuntimeConfig::default(),
            Some(path.clone()),
            Arc::new(DefaultProviderFactory),
        );
        assert!(
            matches!(duplicate, Err(ref err) if err.kind() == io::ErrorKind::AlreadyExists && err.to_string().contains("another winc-aded"))
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        let handle = server.spawn().unwrap();
        let mut client = IpcTransport::connect_from_discovery(&path, || {}).unwrap();
        client.send(RuntimeCommand::Shutdown).unwrap();
        drop(client);
        drop(handle);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn concurrent_daemon_binds_have_one_winner_without_overwriting_discovery() {
        // Repeat with fresh paths, retaining the winner until both attempts have returned.
        for _ in 0..8 {
            let dir = temp_dir("racing-bind");
            let path = dir.join("winc-aded.json");
            let barrier = Arc::new(std::sync::Barrier::new(3));
            let attempts: Vec<_> = (0..2)
                .map(|_| {
                    let path = path.clone();
                    let barrier = barrier.clone();
                    thread::spawn(move || {
                        barrier.wait();
                        DaemonServer::bind(
                            RuntimeConfig::default(),
                            Some(path),
                            Arc::new(DefaultProviderFactory),
                        )
                    })
                })
                .collect();
            barrier.wait();
            let mut winner = None;
            let mut conflicts = 0;
            for attempt in attempts {
                match attempt.join().unwrap() {
                    Ok(server) => {
                        assert!(winner.is_none());
                        winner = Some(server);
                    }
                    Err(err) => {
                        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
                        conflicts += 1;
                    }
                }
            }
            assert_eq!(conflicts, 1);
            let server = winner.unwrap();
            let record = read_discovery(&path).unwrap();
            assert_eq!(record.token, server.token());
            assert_eq!(record.port, server.local_addr().port());
            let mut handle = server.spawn().unwrap();
            handle.stop();
            assert!(!path.exists());
            // Shutdown released the file lock, without unlinking the lock file.
            // Briefly retry if a concurrent test thread forked while the lock FD was open.
            let deadline = std::time::Instant::now() + Duration::from_millis(250);
            let server = loop {
                match DaemonServer::bind(
                    RuntimeConfig::default(),
                    Some(path.clone()),
                    Arc::new(DefaultProviderFactory),
                ) {
                    Ok(server) => break server,
                    Err(err)
                        if err.kind() == io::ErrorKind::AlreadyExists
                            && std::time::Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(err) => panic!("re-bind after shutdown failed: {err}"),
                }
            };
            server.spawn().unwrap().stop();
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn daemon_lock_is_exclusive_across_processes() {
        const CHILD_PATH: &str = "WINC_ADE_TEST_LOCK_CHILD_PATH";
        if let Some(path) = std::env::var_os(CHILD_PATH) {
            let result = DaemonServer::bind(
                RuntimeConfig::default(),
                Some(path.into()),
                Arc::new(DefaultProviderFactory),
            );
            assert!(matches!(result, Err(err) if err.kind() == io::ErrorKind::AlreadyExists));
            return;
        }
        let dir = temp_dir("process-lock");
        let path = dir.join("winc-aded.json");
        let server = DaemonServer::bind(
            RuntimeConfig::default(),
            Some(path.clone()),
            Arc::new(DefaultProviderFactory),
        )
        .unwrap();
        let before = fs::read(&path).unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "ipc::tests::daemon_lock_is_exclusive_across_processes",
            ])
            .env(CHILD_PATH, &path)
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "child failed: {} {}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        server.spawn().unwrap().stop();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn live_lock_prevents_overwriting_unsupported_malformed_or_missing_discovery() {
        for damaged in ["version", "malformed", "missing"] {
            let dir = temp_dir("damaged-live-discovery");
            let path = dir.join("winc-aded.json");
            let server = DaemonServer::bind(
                RuntimeConfig::default(),
                Some(path.clone()),
                Arc::new(DefaultProviderFactory),
            )
            .unwrap();
            let original = fs::read(&path).unwrap();
            match damaged {
                "version" => {
                    let mut record = read_discovery(&path).unwrap();
                    record.version = 999;
                    write_discovery_atomic(&path, &record).unwrap();
                }
                "malformed" => fs::write(&path, "{broken").unwrap(),
                _ => fs::remove_file(&path).unwrap(),
            }
            let before = fs::read(&path).ok();
            let duplicate = DaemonServer::bind(
                RuntimeConfig::default(),
                Some(path.clone()),
                Arc::new(DefaultProviderFactory),
            );
            assert!(matches!(duplicate, Err(err) if err.kind() == io::ErrorKind::AlreadyExists));
            assert_eq!(fs::read(&path).ok(), before);
            fs::write(&path, original).unwrap();
            server.spawn().unwrap().stop();
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn stale_discovery_with_reused_port_requires_ade_welcome() {
        for silent in [false, true] {
            let dir = temp_dir("reused-port");
            let path = dir.join("winc-aded.json");
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            write_discovery_atomic(
                &path,
                &DiscoveryRecord {
                    version: DISCOVERY_VERSION,
                    port: listener.local_addr().unwrap().port(),
                    token: "dead-instance".into(),
                    pid: u32::MAX,
                },
            )
            .unwrap();
            let unrelated = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                if silent {
                    thread::sleep(Duration::from_millis(450));
                } else {
                    let _ = stream.write_all(b"unrelated service\n");
                }
            });
            let server = DaemonServer::bind(
                RuntimeConfig::default(),
                Some(path.clone()),
                Arc::new(DefaultProviderFactory),
            )
            .unwrap();
            assert_eq!(read_discovery(&path).unwrap().token, server.token());
            unrelated.join().unwrap();
            server.spawn().unwrap().stop();
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn legacy_unlocked_daemon_welcome_prevents_takeover_even_with_unknown_version() {
        for version in [DISCOVERY_VERSION, 999] {
            let dir = temp_dir("legacy-daemon");
            let path = dir.join("winc-aded.json");
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let record = DiscoveryRecord {
                version,
                port: listener.local_addr().unwrap().port(),
                token: "legacy-token".into(),
                pid: std::process::id(),
            };
            write_discovery_atomic(&path, &record).unwrap();
            let before = fs::read(&path).unwrap();
            let legacy = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let line = read_bounded_line(
                    &mut BufReader::new(stream.try_clone().unwrap()),
                    &mut Vec::new(),
                    None,
                )
                .unwrap()
                .unwrap();
                assert!(
                    matches!(decode_client_message(&line), Ok(ClientMessage::Hello { token }) if token == "legacy-token")
                );
                write_line(
                    &mut stream,
                    &encode_server_message(&ServerMessage::Welcome {
                        snapshot: RuntimeSnapshot::default(),
                    }),
                )
                .unwrap();
            });
            let result = DaemonServer::bind(
                RuntimeConfig::default(),
                Some(path.clone()),
                Arc::new(DefaultProviderFactory),
            );
            assert!(matches!(result, Err(err) if err.kind() == io::ErrorKind::AlreadyExists));
            assert_eq!(fs::read(&path).unwrap(), before);
            legacy.join().unwrap();
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn discovery_cleanup_checks_pid_token_and_port() {
        let dir = temp_dir("cleanup-identity");
        let path = dir.join("winc-aded.json");
        let record = DiscoveryRecord {
            version: DISCOVERY_VERSION,
            port: 12345,
            token: "owner".into(),
            pid: std::process::id(),
        };
        write_discovery_atomic(&path, &record).unwrap();
        for (pid, token, port) in [
            (record.pid + 1, "owner", record.port),
            (record.pid, "other", record.port),
            (record.pid, "owner", record.port + 1),
        ] {
            remove_discovery_if_owned(&path, pid, token, port);
            assert_eq!(read_discovery(&path).unwrap(), record);
        }
        remove_discovery_if_owned(&path, record.pid, &record.token, record.port);
        assert!(!path.exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
