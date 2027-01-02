//! 轻量本机回环 SOCKS5 → HTTP 代理桥接（纯标准库实现，不依赖第三方库）。
//!
//! 仅监听 `127.0.0.1` 的空闲端口，支持：
//! - `CONNECT host:port` 双向 TCP 透传（不做 TLS 解密）；
//! - 普通 HTTP 绝对 URI 请求转发（剥离逐跳代理头，强制 `Connection: close`）。
//!
//! 目标地址是域名时统一使用 SOCKS5 `ATYP=0x03`（由上游解析域名，等价 `socks5h`）。

use std::io::{self, Read, Write};
use std::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Duration;

const MAX_HEAD_BYTES: usize = 64 * 1024;
const RELAY_BUF: usize = 64 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const IO_TIMEOUT: Duration = Duration::from_secs(15);

/// 上游 SOCKS5 代理地址与可选凭据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Upstream {
    pub(super) host: String,
    pub(super) port: u16,
    pub(super) auth: Option<(String, String)>,
}

impl Upstream {
    /// 解析 `socks5://` 或 `socks5h://` URL；非 SOCKS5 协议或格式非法时返回 `None`。
    pub(super) fn parse(url: &str) -> Option<Self> {
        let (scheme, rest) = url.split_once("://")?;
        if !matches!(scheme.to_ascii_lowercase().as_str(), "socks5" | "socks5h") {
            return None;
        }
        let authority = rest.strip_suffix('/').unwrap_or(rest);
        let (auth, host_port) = match authority.rsplit_once('@') {
            Some((creds, host_port)) => {
                let (user, pass) = creds.split_once(':').unwrap_or((creds, ""));
                (
                    Some((percent_decode(user)?, percent_decode(pass)?)),
                    host_port,
                )
            }
            None => (None, authority),
        };
        let (host, port) = parse_host_port(host_port, 1080)?;
        Some(Self { host, port, auth })
    }

    pub(super) fn local_socks(port: u16) -> Self {
        Self {
            host: "127.0.0.1".to_owned(),
            port,
            auth: None,
        }
    }
}

#[derive(Clone)]
pub(super) enum Route {
    Fixed(Upstream),
    Managed(Arc<super::ssh::Shared>),
}

impl From<Upstream> for Route {
    fn from(value: Upstream) -> Self {
        Self::Fixed(value)
    }
}

/// 运行在 `127.0.0.1` 上的 SOCKS5 → HTTP 桥接服务。
pub(super) struct Bridge {
    port: u16,
    upstream: Arc<RwLock<Route>>,
    stopped: Arc<AtomicBool>,
    accept: Option<thread::JoinHandle<()>>,
}

impl Bridge {
    /// 绑定本机空闲回环端口并启动接收线程。
    pub(super) fn start(upstream: impl Into<Route>) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let upstream = Arc::new(RwLock::new(upstream.into()));
        let stopped = Arc::new(AtomicBool::new(false));
        let accept_upstream = Arc::clone(&upstream);
        let accept_stopped = Arc::clone(&stopped);
        let accept = thread::Builder::new()
            .name("winc-proxy-bridge".into())
            .spawn(move || {
                for incoming in listener.incoming() {
                    if accept_stopped.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(client) = incoming else {
                        if accept_stopped.load(Ordering::Relaxed) {
                            break;
                        }
                        continue;
                    };
                    let _ = client.set_nodelay(true);
                    let upstream = accept_upstream
                        .read()
                        .map(|u| u.clone())
                        .unwrap_or_else(|e| e.into_inner().clone());
                    if let Err(err) = thread::Builder::new()
                        .name("winc-proxy-conn".into())
                        .spawn(move || {
                            let _ = handle_client(client, &upstream);
                        })
                    {
                        eprintln!("winc-proxy: failed to spawn connection thread: {err}");
                    }
                }
            })?;
        Ok(Self {
            port,
            upstream,
            stopped,
            accept: Some(accept),
        })
    }

    pub(super) fn port(&self) -> u16 {
        self.port
    }

    pub(super) fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// 热更新上游 SOCKS5 目标，保持本地 HTTP 监听端口不变。
    pub(super) fn update(&self, upstream: impl Into<Route>) {
        if let Ok(mut guard) = self.upstream.write() {
            *guard = upstream.into();
        }
    }

    pub(super) fn stop(&mut self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(100));
        if let Some(handle) = self.accept.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 探测本机 `127.0.0.1:port` 是否为可用的无认证 SOCKS5 服务。
pub(super) fn socks5_probe(port: u16, timeout: Duration) -> bool {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, timeout) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    if stream.write_all(&[0x05, 0x01, 0x00]).is_err() {
        return false;
    }
    let mut reply = [0u8; 2];
    stream.read_exact(&mut reply).is_ok() && reply == [0x05, 0x00]
}

fn handle_client(mut client: TcpStream, route: &Route) -> io::Result<()> {
    let _ = client.set_read_timeout(Some(IO_TIMEOUT));
    let _ = client.set_write_timeout(Some(IO_TIMEOUT));
    let (head_bytes, leftover) = match read_http_head(&mut client) {
        Ok(Some(head)) => head,
        Ok(None) => return Ok(()),
        Err(err) if err.kind() == io::ErrorKind::InvalidData => {
            write_error(&mut client, "400 Bad Request", "Invalid HTTP request");
            return Ok(());
        }
        Err(_) => return Ok(()),
    };
    let local;
    let upstream = match route {
        Route::Fixed(upstream) => upstream,
        Route::Managed(state) => {
            let Some(port) = state.ready_port() else {
                write_error(
                    &mut client,
                    "503 Service Unavailable",
                    "SSH proxy unavailable",
                );
                return Ok(());
            };
            local = Upstream::local_socks(port);
            &local
        }
    };
    let Ok(head) = std::str::from_utf8(&head_bytes) else {
        write_error(&mut client, "400 Bad Request", "Non-UTF-8 request header");
        return Ok(());
    };
    let mut lines = head.split("\r\n");
    let Some(request_line) = lines.next() else {
        write_error(&mut client, "400 Bad Request", "Empty request line");
        return Ok(());
    };
    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next())
    else {
        write_error(&mut client, "400 Bad Request", "Malformed request line");
        return Ok(());
    };
    if method.eq_ignore_ascii_case("CONNECT") {
        let Some((host, port)) = parse_host_port(target, 443) else {
            write_error(&mut client, "400 Bad Request", "Invalid CONNECT target");
            return Ok(());
        };
        let remote = match socks5_connect(upstream, &host, port, CONNECT_TIMEOUT) {
            Ok(stream) => stream,
            Err(err) => {
                send_upstream_error(&mut client, &err);
                return Ok(());
            }
        };
        let _ = client.set_read_timeout(None);
        let _ = client.set_write_timeout(None);
        let _ = remote.set_read_timeout(None);
        let _ = remote.set_write_timeout(None);
        client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
        if !leftover.is_empty() {
            let mut r = &remote;
            r.write_all(&leftover)?;
        }
        relay(client, remote);
        return Ok(());
    }

    let Some((host, port, origin_target)) = parse_http_target(target) else {
        write_error(&mut client, "400 Bad Request", "Expected absolute HTTP URI");
        return Ok(());
    };
    let mut remote = match socks5_connect(upstream, &host, port, CONNECT_TIMEOUT) {
        Ok(stream) => stream,
        Err(err) => {
            send_upstream_error(&mut client, &err);
            return Ok(());
        }
    };
    let mut rebuilt = Vec::with_capacity(head_bytes.len() + 32);
    let _ = write!(rebuilt, "{method} {origin_target} {version}\r\n");
    let mut has_host = false;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, _)) = line.split_once(':') else {
            continue;
        };
        let lower = name.trim().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "proxy-connection" | "proxy-authorization" | "connection" | "keep-alive"
        ) {
            continue;
        }
        if lower == "host" {
            has_host = true;
        }
        rebuilt.extend_from_slice(line.as_bytes());
        rebuilt.extend_from_slice(b"\r\n");
    }
    if !has_host {
        if host.contains(':') {
            let _ = write!(rebuilt, "Host: [{host}]:{port}\r\n");
        } else if port == 80 {
            let _ = write!(rebuilt, "Host: {host}\r\n");
        } else {
            let _ = write!(rebuilt, "Host: {host}:{port}\r\n");
        }
    }
    rebuilt.extend_from_slice(b"Connection: close\r\n\r\n");
    remote.write_all(&rebuilt)?;
    if !leftover.is_empty() {
        remote.write_all(&leftover)?;
    }
    let _ = client.set_read_timeout(None);
    let _ = client.set_write_timeout(None);
    let _ = remote.set_read_timeout(None);
    let _ = remote.set_write_timeout(None);
    relay(client, remote);
    Ok(())
}

fn send_upstream_error(client: &mut TcpStream, err: &io::Error) {
    if matches!(err.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) {
        write_error(client, "504 Gateway Timeout", "Upstream SOCKS5 timed out");
    } else {
        write_error(client, "502 Bad Gateway", &err.to_string());
    }
}

fn write_error(client: &mut TcpStream, status: &str, msg: &str) {
    let body = format!("{status}: {msg}\n");
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = client.write_all(response.as_bytes());
    let _ = client.flush();
}

fn read_http_head(stream: &mut TcpStream) -> io::Result<Option<(Vec<u8>, Vec<u8>)>> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return if buf.is_empty() {
                Ok(None)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "truncated HTTP header",
                ))
            };
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_header_end(&buf) {
            let leftover = buf.split_off(pos + 4);
            buf.truncate(pos + 2);
            return Ok(Some((buf, leftover)));
        }
        if buf.len() > MAX_HEAD_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "HTTP header too large",
            ));
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn relay(client: TcpStream, remote: TcpStream) {
    let Ok(mut client_r) = client.try_clone() else {
        return;
    };
    let Ok(mut remote_w) = remote.try_clone() else {
        return;
    };
    let c2r = thread::spawn(move || {
        copy_half(&mut client_r, &mut remote_w);
    });
    let mut remote_r = remote;
    let mut client_w = client;
    copy_half(&mut remote_r, &mut client_w);
    let _ = c2r.join();
}

fn copy_half(from: &mut TcpStream, to: &mut TcpStream) {
    let mut buf = vec![0u8; RELAY_BUF];
    loop {
        match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if to.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let _ = to.shutdown(Shutdown::Write);
}

/// 通过上游 SOCKS5（RFC 1928 / RFC 1929）连接 `target_host:target_port`。
pub(super) fn socks5_connect(
    upstream: &Upstream,
    target_host: &str,
    target_port: u16,
    timeout: Duration,
) -> io::Result<TcpStream> {
    let addr = resolve_upstream(&upstream.host, upstream.port)?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    // 1. 方法协商
    if upstream.auth.is_some() {
        stream.write_all(&[0x05, 0x02, 0x00, 0x02])?;
    } else {
        stream.write_all(&[0x05, 0x01, 0x00])?;
    }
    let mut method = [0u8; 2];
    stream.read_exact(&mut method)?;
    if method[0] != 0x05 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "upstream is not a SOCKS5 server",
        ));
    }
    match method[1] {
        0x00 => {}
        0x02 => {
            let Some((user, pass)) = &upstream.auth else {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "SOCKS5 server requires authentication",
                ));
            };
            let u = user.as_bytes();
            let p = pass.as_bytes();
            if u.len() > 255 || p.len() > 255 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "SOCKS5 credentials exceed 255 bytes",
                ));
            }
            let mut auth_req = Vec::with_capacity(3 + u.len() + p.len());
            auth_req.push(0x01);
            auth_req.push(u.len() as u8);
            auth_req.extend_from_slice(u);
            auth_req.push(p.len() as u8);
            auth_req.extend_from_slice(p);
            stream.write_all(&auth_req)?;
            let mut auth_reply = [0u8; 2];
            stream.read_exact(&mut auth_reply)?;
            if auth_reply[1] != 0x00 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "SOCKS5 authentication failed",
                ));
            }
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "SOCKS5 auth method rejected",
            ));
        }
    }

    // 2. 发送 CONNECT 请求（域名使用 ATYP=0x03，由远端解析）
    let mut req = Vec::with_capacity(7 + target_host.len());
    req.extend_from_slice(&[0x05, 0x01, 0x00]);
    if let Ok(ip) = target_host.parse::<IpAddr>() {
        match ip {
            IpAddr::V4(v4) => {
                req.push(0x01);
                req.extend_from_slice(&v4.octets());
            }
            IpAddr::V6(v6) => {
                req.push(0x04);
                req.extend_from_slice(&v6.octets());
            }
        }
    } else {
        let bytes = target_host.as_bytes();
        if bytes.is_empty() || bytes.len() > 255 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid SOCKS5 target hostname",
            ));
        }
        req.push(0x03);
        req.push(bytes.len() as u8);
        req.extend_from_slice(bytes);
    }
    req.extend_from_slice(&target_port.to_be_bytes());
    stream.write_all(&req)?;

    // 3. 读取响应头并消费 BND.ADDR + BND.PORT
    let mut head = [0u8; 4];
    stream.read_exact(&mut head)?;
    if head[0] != 0x05 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid SOCKS5 reply version",
        ));
    }
    if head[1] != 0x00 {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            format!("SOCKS5 connect failed (code {})", head[1]),
        ));
    }
    match head[3] {
        0x01 => {
            let mut skip = [0u8; 6];
            stream.read_exact(&mut skip)?;
        }
        0x04 => {
            let mut skip = [0u8; 18];
            stream.read_exact(&mut skip)?;
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len)?;
            let mut skip = vec![0u8; usize::from(len[0]) + 2];
            stream.read_exact(&mut skip)?;
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unknown SOCKS5 address type in reply",
            ));
        }
    }
    Ok(stream)
}

fn resolve_upstream(host: &str, port: u16) -> io::Result<SocketAddr> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    (host, port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "upstream SOCKS5 host not found"))
}

fn parse_http_target(target: &str) -> Option<(String, u16, String)> {
    let rest = target.strip_prefix("http://")?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = parse_host_port(authority, 80)?;
    Some((host, port, path.to_owned()))
}

fn parse_host_port(input: &str, default_port: u16) -> Option<(String, u16)> {
    let input = input.trim();
    if let Some(rest) = input.strip_prefix('[') {
        let (addr, tail) = rest.split_once(']')?;
        addr.parse::<Ipv6Addr>().ok()?;
        let port = if tail.is_empty() {
            default_port
        } else {
            let p = tail.strip_prefix(':')?;
            let p = p.parse::<u16>().ok()?;
            if p == 0 {
                return None;
            }
            p
        };
        return Some((addr.to_owned(), port));
    }
    match input.rsplit_once(':') {
        Some((host, port_str)) if !host.contains(':') => {
            if host.is_empty() {
                return None;
            }
            let port = port_str.parse::<u16>().ok()?;
            if port == 0 {
                return None;
            }
            Some((host.to_owned(), port))
        }
        Some(_) => None,
        None => {
            if input.is_empty() {
                return None;
            }
            Some((input.to_owned(), default_port))
        }
    }
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            let byte = u8::from_str_radix(hex, 16).ok()?;
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
pub(super) fn relay_for_test(client: TcpStream, remote: TcpStream) {
    relay(client, remote);
}

/// 保证 IPv4 构造函数在单测和未来扩展中保持可见。
#[allow(dead_code)]
fn _is_loopback_v4(addr: SocketAddr) -> bool {
    addr.ip() == IpAddr::V4(Ipv4Addr::LOCALHOST)
}
