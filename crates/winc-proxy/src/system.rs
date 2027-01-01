//! 读取并转换操作系统代理设置（macOS `scutil --proxy` 与 Windows 注册表）。

#![allow(
    clippy::disallowed_methods,
    reason = "只访问本机：读取本机的系统代理设置"
)]

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

const SYSTEM_PROXY_TIMEOUT: Duration = Duration::from_secs(30);

/// 系统的代理设置中联网的命令用得上的部分。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct SystemProxy {
    /// 访问 `http://` 地址用的代理，写作 `主机:端口`。
    pub(super) http: Option<String>,
    /// 访问 `https://` 地址用的代理，写作 `主机:端口`。
    pub(super) https: Option<String>,
    /// SOCKS 代理，写作 `主机:端口`。
    pub(super) socks: Option<String>,
    /// 不经过代理的主机。
    pub(super) bypass: Vec<String>,
}

impl SystemProxy {
    /// 返回要为命令设上的环境变量；没有可用的代理时为空。
    ///
    /// 系统里的 HTTP、HTTPS 代理都是 HTTP 代理（只是分别用于两种地址），地址写 `http://`。只有
    /// SOCKS 代理时用 `socks5h://`，域名交给代理解析。
    pub(super) fn vars(&self) -> Vec<(&'static str, String)> {
        let mut vars = Vec::new();
        if let Some(proxy) = &self.http {
            vars.push(("http_proxy", format!("http://{proxy}")));
        }
        if let Some(proxy) = &self.https {
            vars.push(("https_proxy", format!("http://{proxy}")));
        }
        if vars.is_empty()
            && let Some(proxy) = &self.socks
        {
            vars.push(("all_proxy", format!("socks5h://{proxy}")));
        }
        let bypass = no_proxy(&self.bypass);
        if !vars.is_empty() && !bypass.is_empty() {
            vars.push(("no_proxy", bypass));
        }
        vars
    }

    /// 仅配置了 SOCKS 代理（无 HTTP/HTTPS）时返回 `socks5h://主机:端口`。
    pub(super) fn socks_only(&self) -> Option<String> {
        if self.http.is_none() && self.https.is_none() {
            self.socks.as_ref().map(|proxy| format!("socks5h://{proxy}"))
        } else {
            None
        }
    }

    /// 转换后的 `no_proxy` 字符串；为空时返回 `None`。
    pub(super) fn bypass_list(&self) -> Option<String> {
        let list = no_proxy(&self.bypass);
        (!list.is_empty()).then_some(list)
    }
}

/// 把系统的例外列表换成 `no_proxy` 的写法：逗号分隔的主机名、域名后缀或网段。
fn no_proxy(bypass: &[String]) -> String {
    let hosts = bypass.iter().filter_map(|entry| {
        let entry = entry.trim();
        if let Some(network) = network(entry) {
            return Some(network);
        }
        let host = entry.trim_start_matches('*');
        let plain = !host.is_empty() && !host.contains(['*', '/', '<']);
        plain.then(|| host.to_owned())
    });
    hosts.collect::<Vec<_>>().join(",")
}

/// 把写成地址前缀的例外换成网段：`10.*` → `10.0.0.0/8`，`169.254/16` → `169.254.0.0/16`。
fn network(entry: &str) -> Option<String> {
    let (prefix, bits) = match entry.split_once('/') {
        Some((prefix, bits)) => (prefix, Some(bits.parse::<u8>().ok()?)),
        None => (entry.strip_suffix(".*")?, None),
    };
    let octets: Vec<u8> = (prefix.split('.').map(str::parse))
        .collect::<Result<_, _>>()
        .ok()?;
    if octets.is_empty() || octets.len() > 4 || (bits.is_none() && octets.len() == 4) {
        return None;
    }
    let bits = bits.unwrap_or(8 * octets.len() as u8);
    let mut address = [0u8; 4];
    address[..octets.len()].copy_from_slice(&octets);
    let [a, b, c, d] = address;
    Some(format!("{a}.{b}.{c}.{d}/{bits}"))
}

/// 解析 macOS `scutil --proxy` 的输出。
pub(super) fn parse_scutil(text: &str) -> SystemProxy {
    let mut proxy = SystemProxy::default();
    let mut values = std::collections::HashMap::new();
    for line in text.lines() {
        let Some((key, value)) = line.trim().split_once(" : ") else {
            continue;
        };
        if key.parse::<u32>().is_ok() {
            proxy.bypass.push(value.to_owned());
        } else {
            values.insert(key, value);
        }
    }
    let read = |name: &str| {
        let on = values.get(format!("{name}Enable").as_str()) == Some(&"1");
        let host = values.get(format!("{name}Proxy").as_str()).filter(|_| on)?;
        let port = values.get(format!("{name}Port").as_str())?;
        Some(format!("{}:{port}", split_scheme(host).1))
    };
    proxy.http = read("HTTP");
    proxy.https = read("HTTPS");
    proxy.socks = read("SOCKS");
    proxy
}

/// 把系统设置中的代理地址拆成协议名和地址，地址末尾的 `/` 一并去掉。
fn split_scheme(address: &str) -> (Option<&str>, &str) {
    let (scheme, host) = match address.split_once("://") {
        Some((scheme, host)) => (Some(scheme), host),
        None => (None, address),
    };
    (scheme, host.trim_end_matches('/'))
}

/// 协议名是否表示 SOCKS 代理（`socks`、`socks5`、`socks5h` 等），不区分大小写。
fn is_socks(scheme: &str) -> bool {
    scheme
        .get(..5)
        .is_some_and(|head| head.eq_ignore_ascii_case("socks"))
}

/// 解析 Windows 注册表「Internet Settings」一项的 `reg query` 输出。
pub(super) fn parse_registry(text: &str) -> SystemProxy {
    let value = |name: &str| {
        text.lines().find_map(|line| {
            let mut parts = line.split_whitespace();
            (parts.next()? == name).then(|| parts.nth(1).unwrap_or_default().to_owned())
        })
    };
    let mut proxy = SystemProxy::default();
    let enabled = value("ProxyEnable").is_some_and(|v| v == "0x1");
    let Some(server) = value("ProxyServer").filter(|s| enabled && !s.is_empty()) else {
        return proxy;
    };
    if server.contains('=') {
        for part in server.split(';') {
            match part.split_once('=') {
                Some(("http", host)) => proxy.http = Some(split_scheme(host).1.to_owned()),
                Some(("https", host)) => proxy.https = Some(split_scheme(host).1.to_owned()),
                Some(("socks", host)) => proxy.socks = Some(split_scheme(host).1.to_owned()),
                _ => {}
            }
        }
    } else {
        match split_scheme(&server) {
            (Some(scheme), host) if is_socks(scheme) => proxy.socks = Some(host.to_owned()),
            (_, host) => {
                proxy.http = Some(host.to_owned());
                proxy.https = Some(host.to_owned());
            }
        }
    }
    let bypass = value("ProxyOverride").unwrap_or_default();
    proxy.bypass = bypass.split(';').map(str::to_owned).collect();
    proxy
}

/// 读出系统现在的代理设置；读不到时为 `None`。
fn system_proxy() -> Option<SystemProxy> {
    let mut command = if cfg!(target_os = "macos") {
        let mut command = Command::new("scutil");
        command.arg("--proxy");
        command
    } else if cfg!(windows) {
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";
        let mut command = Command::new("reg");
        command.args(["query", key]);
        command
    } else {
        return None;
    };
    #[cfg(windows)]
    // Windows 上图形程序启动命令行工具时默认弹出控制台窗口：`CREATE_NO_WINDOW`。
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    let stdout = run_stdout_with_timeout(&mut command, SYSTEM_PROXY_TIMEOUT)?;
    let text = String::from_utf8_lossy(&stdout);
    Some(if cfg!(windows) {
        parse_registry(&text)
    } else {
        parse_scutil(&text)
    })
}

fn run_stdout_with_timeout(command: &mut Command, timeout: Duration) -> Option<Vec<u8>> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return None;
            }
        }
    };
    let output = reader.join().ok()?;
    status.success().then_some(output)
}

/// 读到的系统代理保留多久。
const PROXY_FRESH: Duration = Duration::from_secs(10);

static CACHED: Mutex<Option<(Instant, SystemProxy)>> = Mutex::new(None);

/// 系统的代理设置，[`PROXY_FRESH`] 之内复用上次读到的。
pub(super) fn cached_proxy() -> SystemProxy {
    let mut cached = CACHED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((at, proxy)) = cached.as_ref()
        && at.elapsed() < PROXY_FRESH
    {
        return proxy.clone();
    }
    let proxy = system_proxy().unwrap_or_default();
    *cached = Some((Instant::now(), proxy.clone()));
    proxy
}
