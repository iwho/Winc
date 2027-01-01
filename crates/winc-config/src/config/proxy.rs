//! 验证联网命令使用的代理地址。

use std::borrow::Cow;
use std::net::Ipv6Addr;

use super::Config;

/// 托管的 SSH 动态 SOCKS5 代理隧道配置（`network.sshProxy`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SshProxy {
    /// 是否启用托管 SSH 动态隧道，默认为否。
    pub enabled: Option<bool>,
    /// `~/.ssh/config` 主机别名或 `[user@]host[:port]`。
    pub host: Option<String>,
    /// 本地回环 SOCKS5 监听端口（仅 `127.0.0.1`）；`0` 或未设置表示自动选择空闲端口。
    pub port: Option<u16>,
    /// 启用时是否随应用启动自动拉起，默认为是。
    pub auto_start: Option<bool>,
    /// 附加传给 `ssh` 的参数（如 `-i`、`-J`），禁止覆盖 `-N`/`-D`/`-L`/`-R`/`-W`。
    pub extra_args: Vec<String>,
}

impl SshProxy {
    /// 是否没有任何已配置项。
    pub fn is_empty(&self) -> bool {
        self.enabled.is_none()
            && self.host.is_none()
            && self.port.is_none()
            && self.auto_start.is_none()
            && self.extra_args.is_empty()
    }

    /// 检查 `extra_args` 中是否包含不允许覆盖隧道控制的参数，返回首个非法参数。
    pub fn forbidden_arg(arg: &str) -> bool {
        if arg == "--" || arg == "-N" || arg == "-T" || arg == "-f" {
            return true;
        }
        // 禁止独立或内联形式的转发与选项终止参数：-D/-L/-R/-W/-D1080 等。
        if let Some(rest) = arg.strip_prefix('-') {
            if let Some(first) = rest.chars().next()
                && matches!(first, 'D' | 'L' | 'R' | 'W')
            {
                return true;
            }
            // 禁止组合短标志中夹带 N/f/D/L/R/W，如 -fN、-ND1080。
            if !rest.starts_with('-') && rest.len() > 1 {
                let mut chars = rest.chars();
                if let Some(first) = chars.next()
                    && !matches!(first, 'i' | 'J' | 'o' | 'p' | 'l' | 'F' | 'E' | 'b' | 'c' | 'm')
                    && rest
                        .chars()
                        .any(|c| matches!(c, 'D' | 'L' | 'R' | 'W' | 'N' | 'f'))
                {
                    return true;
                }
            }
        }
        false
    }
}

impl Config {
    /// 验证代理地址并补全省略的 HTTP 协议。地址为空或无效时返回 `None`。
    ///
    /// 地址由协议、可选的用户名和密码、主机和端口组成，末尾可以带 `/`；协议省略时视为 HTTP，
    /// 此时必须写端口。
    pub fn proxy_address(address: &str) -> Option<Cow<'_, str>> {
        if address.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return None;
        }

        let (authority, bare) = match address.split_once("://") {
            Some(("http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h", authority)) => {
                (authority, false)
            }
            Some(_) => return None,
            None => (address, true),
        };
        // 复制来的地址常以 `/` 结尾，联网命令同样接受。
        let authority = authority.strip_suffix('/').unwrap_or(authority);
        let host = if let Some((credentials, host)) = authority.split_once('@') {
            let user = credentials.split(':').next()?;
            if user.is_empty() || !valid_credentials(credentials) {
                return None;
            }
            host
        } else {
            authority
        };
        let port = if let Some(host) = host.strip_prefix('[') {
            let (ip, tail) = host.split_once(']')?;
            ip.parse::<Ipv6Addr>().ok()?;
            if tail.is_empty() {
                None
            } else {
                Some(tail.strip_prefix(':')?)
            }
        } else {
            let (name, port) = host
                .split_once(':')
                .map_or((host, None), |(name, port)| (name, Some(port)));
            let name = name.strip_suffix('.').unwrap_or(name);
            if !name.split('.').all(|label| {
                !label.is_empty()
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            }) {
                return None;
            }
            port
        };
        if let Some(port) = port {
            if !port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().ok()? == 0 {
                return None;
            }
        } else if bare {
            return None;
        }

        Some(if bare {
            Cow::Owned(format!("http://{address}"))
        } else {
            Cow::Borrowed(address)
        })
    }
}

fn valid_credentials(credentials: &str) -> bool {
    let mut bytes = credentials.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            if !(0..2).all(|_| bytes.next().is_some_and(|b| b.is_ascii_hexdigit())) {
                return false;
            }
        } else if !(byte.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:".contains(&byte)) {
            return false;
        }
    }
    true
}
