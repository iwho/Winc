//! 统一代理管理：支持自定义代理、系统代理、托管 SSH 动态隧道（`ssh -D`）与本机 SOCKS5→HTTP 桥接。

mod bridge;
mod ssh;
mod system;

use std::ffi::{OsStr, OsString};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};

use winc_config::Config;

use bridge::{Bridge, Upstream};
use ssh::{SshSpec, SshState, SshTunnel};
use system::cached_proxy;

/// 默认绕过代理的本机地址。
pub const DEFAULT_NO_PROXY: &str = "localhost,127.0.0.1,::1";

/// 代理环境变量（大小写两种写法）。
pub const PROXY_VARS: [&str; 6] = [
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
];

/// 包含 `no_proxy` / `NO_PROXY` 在内的全部代理环境变量。
pub const ALL_PROXY_VARS: [&str; 8] = [
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
];

/// 可以单独开关代理的作用域。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// 用户自己的 `git` 命令。
    Git,
    /// 提交信息 AI 请求。
    Ai,
    /// 本机 Agent 子进程（远端 SSH Agent 不走本机代理）。
    Agent,
    /// 新建的 Winc 内置本机终端。
    Terminal,
}

/// 解析后的代理应用策略。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyPolicy {
    /// 不修改进程代理环境变量。
    Inherit,
    /// 显式关闭代理：移除代理环境变量。
    Clear,
    /// 显式设置代理环境变量（覆盖继承环境）。
    Set(Vec<(OsString, OsString)>),
    /// 已启用 SSH 隧道但尚未就绪或失败：明确报错，不静默回退直连。
    Unavailable(String),
}

/// 当前生效的代理来源类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    /// 跟随系统代理设置。
    System,
    /// 仅使用继承的环境变量。
    Environment,
    /// 使用 `network.proxy` 自定义地址。
    Custom,
    /// 使用托管的 SSH 动态隧道。
    Ssh,
}

/// 托管 SSH 动态隧道的对外状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelStatus {
    /// 未启用 SSH 动态隧道。
    Disabled,
    /// 已启用但当前未启动。
    Stopped,
    /// 正在连接并等待 SOCKS5 就绪。
    Connecting {
        /// 本机监听端口。
        port: u16,
    },
    /// 隧道已就绪可用。
    Ready {
        /// 本机 SOCKS5 监听端口。
        socks_port: u16,
        /// 已启用的本机 HTTP 桥接端口（未启用桥接时为 `None`）。
        http_port: Option<u16>,
    },
    /// 断开后正在退避重连。
    Reconnecting {
        /// 当前重试次数。
        attempt: u32,
        /// 最近一次断开原因。
        error: String,
    },
    /// 启动或重连失败。
    Failed {
        /// 脱敏后的错误原因。
        error: String,
    },
}

/// 供界面展示的当前代理状态快照（已脱敏，不含密码）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusSnapshot {
    /// 当前生效的代理来源。
    pub source: SourceKind,
    /// 当前对外生效的脱敏代理 URL（系统/环境变量模式为 `None`）。
    pub effective_url: Option<String>,
    /// 本机 SOCKS5→HTTP 桥接监听端口（未启动时为 `None`）。
    pub bridge_port: Option<u16>,
    /// SSH 动态隧道状态。
    pub tunnel: TunnelStatus,
}

#[derive(Clone)]
struct Settings {
    follow_system: bool,
    custom: Option<String>,
    no_proxy: Option<String>,
    socks_to_http: bool,
    git: bool,
    ai: bool,
    agent: bool,
    terminal: bool,
    ssh_enabled: bool,
    ssh_host: Option<String>,
    ssh_port: Option<u16>,
    ssh_auto_start: bool,
    ssh_extra_args: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            follow_system: true,
            custom: None,
            no_proxy: None,
            socks_to_http: true,
            git: true,
            ai: true,
            agent: true,
            terminal: true,
            ssh_enabled: false,
            ssh_host: None,
            ssh_port: None,
            ssh_auto_start: true,
            ssh_extra_args: Vec::new(),
        }
    }
}

impl Settings {
    fn from_config(config: &Config) -> Self {
        let custom = config
            .network_proxy
            .as_deref()
            .and_then(Config::proxy_address)
            .map(std::borrow::Cow::into_owned);
        Self {
            follow_system: config.system_proxy != Some(false),
            custom,
            no_proxy: config
                .network_no_proxy
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            socks_to_http: config.network_socks_to_http != Some(false),
            git: config.network_proxy_git != Some(false),
            ai: config.network_proxy_ai != Some(false),
            agent: config.network_proxy_agent != Some(false),
            terminal: config.network_proxy_terminal != Some(false),
            ssh_enabled: config.network_ssh_proxy.enabled == Some(true),
            ssh_host: config
                .network_ssh_proxy
                .host
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            ssh_port: config.network_ssh_proxy.port.filter(|&p| p != 0),
            ssh_auto_start: config.network_ssh_proxy.auto_start != Some(false),
            ssh_extra_args: config.network_ssh_proxy.extra_args.clone(),
        }
    }

    fn scope_enabled(&self, scope: Scope) -> bool {
        match scope {
            Scope::Git => self.git,
            Scope::Ai => self.ai,
            Scope::Agent => self.agent,
            Scope::Terminal => self.terminal,
        }
    }

    fn ssh_spec(&self) -> Option<SshSpec> {
        let host = self.ssh_host.clone()?;
        Some(SshSpec::new(
            host,
            self.ssh_port,
            self.ssh_extra_args.clone(),
        ))
    }

    /// 供单元测试验证纯静态变量策略（无 SSH 隧道时使用）。
    #[cfg(test)]
    fn apply_static(
        &self,
        command: &mut Command,
        inherited: impl Fn(&str) -> Option<OsString>,
    ) {
        if let Some(address) = &self.custom {
            apply_url(command, address, self.no_proxy.as_deref(), inherited);
        } else if self.follow_system {
            apply_system(command, self.no_proxy.as_deref(), inherited);
        }
    }
}

struct Manager {
    settings: Settings,
    tunnel: Option<SshTunnel>,
    bridge: Option<Bridge>,
    listener: Arc<dyn Fn() + Send + Sync>,
}

impl Manager {
    fn new() -> Self {
        Self {
            settings: Settings::default(),
            tunnel: None,
            bridge: None,
            listener: Arc::new(|| {}),
        }
    }

    fn notify(&self) {
        (self.listener)();
    }

    fn configure(&mut self, config: &Config) {
        let next = Settings::from_config(config);
        let ssh_changed = self.settings.ssh_enabled != next.ssh_enabled
            || self.settings.ssh_host != next.ssh_host
            || self.settings.ssh_port != next.ssh_port
            || self.settings.ssh_extra_args != next.ssh_extra_args;
        self.settings = next;

        if !self.settings.ssh_enabled {
            if let Some(mut tunnel) = self.tunnel.take() {
                tunnel.stop();
            }
            self.sync_bridge();
            self.notify();
            return;
        }

        if ssh_changed || (self.tunnel.is_none() && self.settings.ssh_auto_start) {
            if let Some(mut old) = self.tunnel.take() {
                old.stop();
            }
            if self.settings.ssh_auto_start
                && let Some(spec) = self.settings.ssh_spec()
            {
                let listener = Arc::clone(&self.listener);
                self.tunnel = Some(SshTunnel::start(spec, listener));
            }
        }
        self.sync_bridge();
        self.notify();
    }

    fn connect_ssh(&mut self) {
        if !self.settings.ssh_enabled {
            return;
        }
        let Some(spec) = self.settings.ssh_spec() else {
            self.notify();
            return;
        };
        if let Some(mut old) = self.tunnel.take() {
            old.stop();
        }
        let listener = Arc::clone(&self.listener);
        self.tunnel = Some(SshTunnel::start(spec, listener));
        self.sync_bridge();
        self.notify();
    }

    fn disconnect_ssh(&mut self) {
        if let Some(mut old) = self.tunnel.take() {
            old.stop();
        }
        self.sync_bridge();
        self.notify();
    }

    fn shutdown(&mut self) {
        if let Some(mut tunnel) = self.tunnel.take() {
            tunnel.stop();
        }
        if let Some(mut bridge) = self.bridge.take() {
            bridge.stop();
        }
    }

    /// 按当前有效 SOCKS5 上游按需启动/热更新/停止本地 HTTP 桥接。
    fn ensure_bridge(&mut self, upstream: Option<Upstream>) -> Result<Option<u16>, String> {
        // Existing CLI processes retain their HTTP_PROXY across SSH restarts.
        let route = if !self.settings.socks_to_http {
            None
        } else if self.settings.ssh_enabled {
            self.tunnel
                .as_ref()
                .filter(|_| upstream.is_some() || self.bridge.is_some())
                .map(|t| bridge::Route::Managed(Arc::clone(&t.shared)))
        } else {
            upstream.map(bridge::Route::Fixed)
        };
        let Some(route) = route else {
            if let Some(mut bridge) = self.bridge.take() {
                bridge.stop();
            }
            return Ok(None);
        };
        if let Some(bridge) = &self.bridge {
            bridge.update(route);
            return Ok(Some(bridge.port()));
        }
        let bridge = Bridge::start(route)
            .map_err(|err| format!("failed to start SOCKS5-to-HTTP bridge: {err}"))?;
        let port = bridge.port();
        self.bridge = Some(bridge);
        Ok(Some(port))
    }

    fn sync_bridge(&mut self) {
        let upstream = self.active_socks_upstream();
        let _ = self.ensure_bridge(upstream);
    }

    fn active_socks_upstream(&self) -> Option<Upstream> {
        if self.settings.ssh_enabled {
            let tunnel = self.tunnel.as_ref()?;
            if let SshState::Ready { port } = tunnel.state() {
                return Some(Upstream::local_socks(port));
            }
            return None;
        }
        if let Some(url) = &self.settings.custom {
            return Upstream::parse(url);
        }
        None
    }

    fn tunnel_status(&self) -> TunnelStatus {
        if !self.settings.ssh_enabled {
            return TunnelStatus::Disabled;
        }
        if self.settings.ssh_host.is_none() {
            return TunnelStatus::Failed {
                error: "network.sshProxy.host is not set".to_owned(),
            };
        }
        let Some(tunnel) = &self.tunnel else {
            return TunnelStatus::Stopped;
        };
        match tunnel.state() {
            SshState::Stopped => TunnelStatus::Stopped,
            SshState::Connecting { port } => TunnelStatus::Connecting { port },
            SshState::Ready { port } => TunnelStatus::Ready {
                socks_port: port,
                http_port: self.bridge.as_ref().map(Bridge::port),
            },
            SshState::Reconnecting { attempt, error, .. } => {
                TunnelStatus::Reconnecting { attempt, error }
            }
            SshState::Failed { error } => TunnelStatus::Failed { error },
        }
    }

    fn status(&mut self) -> StatusSnapshot {
        self.sync_bridge();
        let source = if self.settings.ssh_enabled {
            SourceKind::Ssh
        } else if self.settings.custom.is_some() {
            SourceKind::Custom
        } else if self.settings.follow_system && cfg!(any(target_os = "macos", windows)) {
            SourceKind::System
        } else {
            SourceKind::Environment
        };
        let effective_url = match source {
            SourceKind::Ssh => match self.tunnel.as_ref().map(SshTunnel::state) {
                Some(SshState::Ready { port }) => {
                    if let Some(bridge) = &self.bridge {
                        Some(bridge.url())
                    } else {
                        Some(format!("socks5h://127.0.0.1:{port}"))
                    }
                }
                _ => None,
            },
            SourceKind::Custom => {
                if let Some(bridge) = &self.bridge {
                    Some(bridge.url())
                } else {
                    self.settings.custom.as_deref().map(redact_url)
                }
            }
            SourceKind::System | SourceKind::Environment => None,
        };
        StatusSnapshot {
            source,
            effective_url,
            bridge_port: self.bridge.as_ref().map(Bridge::port),
            tunnel: self.tunnel_status(),
        }
    }

    fn policy(&mut self, scope: Option<Scope>) -> ProxyPolicy {
        if let Some(scope) = scope
            && !self.settings.scope_enabled(scope)
        {
            return ProxyPolicy::Clear;
        }

        let no_proxy_setting = self.settings.no_proxy.clone();
        // 1. 托管 SSH 动态隧道（最高优先级，未就绪时明确报错不回退）
        if self.settings.ssh_enabled {
            if self.settings.ssh_host.is_none() {
                return ProxyPolicy::Unavailable(
                    "SSH proxy enabled but network.sshProxy.host is empty".to_owned(),
                );
            }
            let Some(tunnel) = &self.tunnel else {
                return ProxyPolicy::Unavailable("SSH proxy tunnel is stopped".to_owned());
            };
            return match tunnel.state() {
                SshState::Ready { port } => {
                    let target = match self.ensure_bridge(Some(Upstream::local_socks(port))) {
                        Ok(Some(http_port)) => format!("http://127.0.0.1:{http_port}"),
                        Ok(None) => format!("socks5h://127.0.0.1:{port}"),
                        Err(err) => return ProxyPolicy::Unavailable(err),
                    };
                    ProxyPolicy::Set(vars_for_url(&target, no_proxy_setting.as_deref(), |v| {
                        std::env::var_os(v)
                    }))
                }
                SshState::Connecting { port } => {
                    ProxyPolicy::Unavailable(format!("SSH proxy connecting on 127.0.0.1:{port}"))
                }
                SshState::Reconnecting { attempt, error, .. } => ProxyPolicy::Unavailable(format!(
                    "SSH proxy reconnecting (attempt {attempt}): {error}"
                )),
                SshState::Failed { error } => {
                    ProxyPolicy::Unavailable(format!("SSH proxy failed: {error}"))
                }
                SshState::Stopped => {
                    ProxyPolicy::Unavailable("SSH proxy tunnel is stopped".to_owned())
                }
            };
        }

        // 2. 自定义代理地址
        if let Some(custom) = self.settings.custom.clone() {
            let upstream = Upstream::parse(&custom);
            let target = match self.ensure_bridge(upstream) {
                Ok(Some(http_port)) => format!("http://127.0.0.1:{http_port}"),
                Ok(None) => custom,
                Err(err) => return ProxyPolicy::Unavailable(err),
            };
            return ProxyPolicy::Set(vars_for_url(&target, no_proxy_setting.as_deref(), |v| {
                std::env::var_os(v)
            }));
        }

        // 3. 系统代理（仅在进程本身没有代理变量时补充）
        if self.settings.follow_system && !env_has_proxy(|v| std::env::var_os(v)) {
            let sys = cached_proxy();
            if let Some(socks_url) = sys.socks_only()
                && self.settings.socks_to_http
                && let Some(upstream) = Upstream::parse(&socks_url)
                && let Ok(Some(http_port)) = self.ensure_bridge(Some(upstream))
            {
                let bypass = no_proxy_setting.or_else(|| sys.bypass_list());
                let target = format!("http://127.0.0.1:{http_port}");
                return ProxyPolicy::Set(vars_for_url(&target, bypass.as_deref(), |v| {
                    std::env::var_os(v)
                }));
            }
            let vars = sys.vars();
            if !vars.is_empty() {
                let mut out = Vec::new();
                for (k, v) in vars {
                    if k == "no_proxy" {
                        continue;
                    }
                    push_var_pair(&mut out, k, &v);
                }
                let bypass = no_proxy_setting
                    .or_else(|| sys.bypass_list())
                    .unwrap_or_else(|| DEFAULT_NO_PROXY.to_owned());
                push_var_pair(&mut out, "no_proxy", &bypass);
                return ProxyPolicy::Set(out);
            }
        }

        ProxyPolicy::Inherit
    }
}

static MANAGER: Mutex<Option<Manager>> = Mutex::new(None);

fn with_manager<R>(f: impl FnOnce(&mut Manager) -> R) -> R {
    let mut guard = MANAGER.lock().unwrap_or_else(PoisonError::into_inner);
    let manager = guard.get_or_insert_with(Manager::new);
    f(manager)
}

/// 应用新的代理配置（变更 SSH 隧道或桥接时自动同步）。
pub fn configure(config: &Config) {
    with_manager(|m| m.configure(config));
}

/// 注册代理状态变更回调（在后台线程调用，请仅发轻量唤醒事件）。
pub fn set_status_listener(listener: impl Fn() + Send + Sync + 'static) {
    with_manager(|m| m.listener = Arc::new(listener));
}

/// Read the agent tunnel state without starting a bridge or changing proxy policy.
pub fn agent_tunnel_status() -> TunnelStatus {
    with_manager(|m| {
        if m.settings.scope_enabled(Scope::Agent) {
            m.tunnel_status()
        } else {
            TunnelStatus::Disabled
        }
    })
}

/// 返回当前代理与隧道的状态快照（凭据已脱敏）。
pub fn status() -> StatusSnapshot {
    with_manager(Manager::status)
}

/// 手动启动/重连托管 SSH 动态隧道。
pub fn connect_ssh() {
    with_manager(Manager::connect_ssh);
}

/// 手动断开托管 SSH 动态隧道。
pub fn disconnect_ssh() {
    with_manager(Manager::disconnect_ssh);
}

/// 停止托管的 SSH 隧道与本地桥接服务（应用退出时调用）。
pub fn shutdown() {
    with_manager(Manager::shutdown);
}

/// 计算指定作用域当前的代理策略。
pub fn policy_for(scope: Scope) -> ProxyPolicy {
    with_manager(|m| m.policy(Some(scope)))
}

/// 计算默认（联网命令）当前的代理策略。
pub fn policy() -> ProxyPolicy {
    with_manager(|m| m.policy(None))
}

/// 为 `command` 应用代理策略（不报错版本，供无需拦截的调用方使用）。
pub fn apply(command: &mut Command) {
    let _ = apply_checked(command);
}

/// 为 `command` 应用指定作用域的代理策略（不报错版本）。
pub fn apply_for(command: &mut Command, scope: Scope) {
    let _ = apply_for_checked(command, scope);
}

/// 为 `command` 应用默认代理策略；启用 SSH 隧道但未就绪时返回错误且不回退直连。
///
/// # Errors
///
/// 启用了托管 SSH 动态隧道但隧道尚未就绪或失败，或本机 HTTP 桥接启动失败时返回错误描述。
pub fn apply_checked(command: &mut Command) -> Result<(), String> {
    apply_policy(command, policy())
}

/// 为 `command` 应用指定作用域的代理策略；启用 SSH 隧道但未就绪时返回错误且不回退直连。
///
/// # Errors
///
/// 启用了托管 SSH 动态隧道但隧道尚未就绪或失败，或本机 HTTP 桥接启动失败时返回错误描述。
pub fn apply_for_checked(command: &mut Command, scope: Scope) -> Result<(), String> {
    apply_policy(command, policy_for(scope))
}

fn apply_policy(command: &mut Command, policy: ProxyPolicy) -> Result<(), String> {
    match policy {
        ProxyPolicy::Inherit => Ok(()),
        ProxyPolicy::Clear => {
            for name in PROXY_VARS {
                command.env_remove(name);
            }
            Ok(())
        }
        ProxyPolicy::Set(vars) => {
            for name in ALL_PROXY_VARS {
                command.env_remove(name);
            }
            for (k, v) in vars {
                command.env(k, v);
            }
            Ok(())
        }
        ProxyPolicy::Unavailable(err) => Err(err),
    }
}

/// `command` 运行时是否带着代理变量，命令上设过的优先于本进程的。
pub fn configured(command: &Command) -> bool {
    configured_with(command, |var| std::env::var_os(var))
}

/// 隐藏代理 URL 中的用户名和密码（用于日志和设置页显示）。
pub fn redact_url(address: &str) -> String {
    let trimmed = address.trim_end_matches('/');
    match trimmed.split_once('@') {
        Some((user, host)) => match user.split_once("://") {
            Some((scheme, _)) => format!("{scheme}://{host}"),
            None => host.to_owned(),
        },
        None => trimmed.to_owned(),
    }
}

fn env_has_proxy(inherited: impl Fn(&str) -> Option<OsString>) -> bool {
    PROXY_VARS
        .iter()
        .any(|name| inherited(name).is_some_and(|v| !v.is_empty()))
}

fn variable(
    command: &Command,
    name: &str,
    inherited: &impl Fn(&str) -> Option<OsString>,
) -> Option<OsString> {
    let matches = |key: &OsStr| {
        key == name || cfg!(windows) && key.as_encoded_bytes().eq_ignore_ascii_case(name.as_bytes())
    };
    match command.get_envs().find(|(key, _)| matches(key)) {
        Some((_, value)) => value.map(OsStr::to_owned),
        None => inherited(name),
    }
}

fn configured_with(command: &Command, inherited: impl Fn(&str) -> Option<OsString>) -> bool {
    PROXY_VARS
        .iter()
        .any(|name| variable(command, name, &inherited).is_some_and(|value| !value.is_empty()))
}

#[cfg(test)]
fn apply_system(
    command: &mut Command,
    no_proxy_override: Option<&str>,
    inherited: impl Fn(&str) -> Option<OsString>,
) {
    if !configured_with(command, inherited) {
        let sys = cached_proxy();
        for (name, value) in sys.vars() {
            if name == "no_proxy" && no_proxy_override.is_some() {
                continue;
            }
            command.env(name, value);
        }
        if let Some(bypass) = no_proxy_override
            && !sys.vars().is_empty()
        {
            command.env("no_proxy", bypass);
            if !cfg!(windows) {
                command.env("NO_PROXY", bypass);
            }
        }
    }
}

#[cfg(test)]
fn apply_url(
    command: &mut Command,
    address: &str,
    no_proxy_override: Option<&str>,
    inherited: impl Fn(&str) -> Option<OsString>,
) {
    for &name in &PROXY_VARS {
        if !cfg!(windows) || name.as_bytes()[0].is_ascii_lowercase() {
            command.env(name, address);
        }
    }
    if let Some(bypass) = no_proxy_override {
        command.env("no_proxy", bypass);
        if !cfg!(windows) {
            command.env("NO_PROXY", bypass);
        }
    } else if variable(command, "no_proxy", &inherited).is_none() {
        let bypass = variable(command, "NO_PROXY", &inherited)
            .unwrap_or_else(|| DEFAULT_NO_PROXY.into());
        command.env("no_proxy", bypass);
    }
}

fn vars_for_url(
    address: &str,
    no_proxy_override: Option<&str>,
    inherited: impl Fn(&str) -> Option<OsString>,
) -> Vec<(OsString, OsString)> {
    let mut vars = Vec::new();
    for &name in &PROXY_VARS {
        if !cfg!(windows) || name.as_bytes()[0].is_ascii_lowercase() {
            vars.push((OsString::from(name), OsString::from(address)));
        }
    }
    let bypass = no_proxy_override
        .map(OsString::from)
        .or_else(|| inherited("no_proxy").filter(|v| !v.is_empty()))
        .or_else(|| inherited("NO_PROXY").filter(|v| !v.is_empty()))
        .unwrap_or_else(|| OsString::from(DEFAULT_NO_PROXY));
    vars.push((OsString::from("no_proxy"), bypass.clone()));
    if !cfg!(windows) {
        vars.push((OsString::from("NO_PROXY"), bypass));
    }
    vars
}

fn push_var_pair(out: &mut Vec<(OsString, OsString)>, lower: &str, value: &str) {
    out.push((OsString::from(lower), OsString::from(value)));
    if !cfg!(windows) {
        out.push((OsString::from(lower.to_ascii_uppercase()), OsString::from(value)));
    }
}

#[cfg(test)]
mod tests;
