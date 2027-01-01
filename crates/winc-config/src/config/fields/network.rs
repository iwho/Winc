//! 联网配置项的读写规则。

use super::*;

/// `network` 一节。
pub(super) const NETWORK: &[Field] = &[
    bool_field!("systemProxy", system_proxy),
    Field {
        key: "proxy",
        hint: Hint::String,
        read: |config, value, name, problems| {
            if let Some(address) = value.as_str() {
                if !address.is_empty() && Config::proxy_address(address).is_none() {
                    problems.push(t!("config-proxy-invalid", name = name));
                }
                config.network_proxy = Some(address.to_owned());
            } else {
                problems.push(t!("config-not-string", name = name));
            }
        },
        write: |config| config.network_proxy.clone().map(Json::String),
    },
    string_field!("noProxy", network_no_proxy),
    bool_field!("proxyGit", network_proxy_git),
    bool_field!("proxyAi", network_proxy_ai),
    bool_field!("proxyAgent", network_proxy_agent),
    bool_field!("proxyTerminal", network_proxy_terminal),
    bool_field!("socksToHttp", network_socks_to_http),
    Field {
        key: "sshProxy",
        hint: Hint::Object,
        read: read_ssh_proxy,
        write: write_ssh_proxy,
    },
];

fn read_ssh_proxy(config: &mut Config, value: &Json, name: &str, problems: &mut Problems) {
    let Some(map) = value.as_object() else {
        problems.push(t!("config-not-object", name = name));
        return;
    };
    let mut ssh = SshProxy::default();
    for (key, item) in map {
        let field = format!("{name}.{key}");
        match key.as_str() {
            "enabled" => ssh.enabled = read_bool(item, &field, problems),
            "host" => ssh.host = read_string(item, &field, problems),
            "port" => {
                let label = t!("config-label-port");
                ssh.port = read_u64(item, &field, 0.0..=65535.0, label, problems).map(|p| p as u16);
            }
            "autoStart" => ssh.auto_start = read_bool(item, &field, problems),
            "extraArgs" => match item {
                Json::Array(items) => {
                    for entry in items {
                        let Some(arg) = entry.as_str() else {
                            problems.push(t!("config-not-string", name = field.as_str()));
                            continue;
                        };
                        if arg.is_empty() || arg.chars().any(char::is_control) {
                            problems.push(t!(
                                "config-ssh-proxy-arg-invalid",
                                name = field.as_str(),
                                arg = arg
                            ));
                            continue;
                        }
                        if SshProxy::forbidden_arg(arg) {
                            problems.push(t!(
                                "config-ssh-proxy-arg-forbidden",
                                name = field.as_str(),
                                arg = arg
                            ));
                            continue;
                        }
                        ssh.extra_args.push(arg.to_owned());
                    }
                }
                _ => problems.push(t!("config-not-array", name = field)),
            },
            _ => {}
        }
    }
    config.network_ssh_proxy = ssh;
}

fn write_ssh_proxy(config: &Config) -> Option<Json> {
    let ssh = &config.network_ssh_proxy;
    if ssh.is_empty() {
        return None;
    }
    let mut map = BTreeMap::new();
    if let Some(enabled) = ssh.enabled {
        map.insert("enabled".to_owned(), Json::Bool(enabled));
    }
    if let Some(host) = &ssh.host {
        map.insert("host".to_owned(), Json::String(host.clone()));
    }
    if let Some(port) = ssh.port {
        map.insert("port".to_owned(), Json::Number(f64::from(port)));
    }
    if let Some(auto_start) = ssh.auto_start {
        map.insert("autoStart".to_owned(), Json::Bool(auto_start));
    }
    if !ssh.extra_args.is_empty() {
        map.insert(
            "extraArgs".to_owned(),
            Json::Array(ssh.extra_args.iter().cloned().map(Json::String).collect()),
        );
    }
    Some(Json::Object(map))
}
