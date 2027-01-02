//! `proxy` 模块测试：静态策略、系统代理转换、SOCKS5→HTTP 桥接与托管 SSH 动态隧道状态机。

use super::*;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

#[test]
fn a_custom_proxy_replaces_inherited_variables_but_keeps_their_exceptions() {
    let custom = |address: &str| {
        let config = Config {
            network_proxy: Some(address.to_owned()),
            ..Config::default()
        };
        Settings::from_config(&config)
    };
    let inherited = |var: &str| PROXY_VARS.contains(&var).then(|| "http://corp:8080".into());
    let mut command = Command::new("git");
    command.env("HTTPS_PROXY", "http://mine:1");
    custom("u:p@[::1]:8080").apply_static(&mut command, inherited);
    for var in PROXY_VARS {
        let value = variable(&command, var, &inherited);
        assert_eq!(
            value.as_deref(),
            Some(OsStr::new("http://u:p@[::1]:8080")),
            "{var}"
        );
    }
    let bypass = variable(&command, "no_proxy", &inherited);
    assert_eq!(
        bypass.as_deref(),
        Some(OsStr::new("localhost,127.0.0.1,::1"))
    );
    let mut command = Command::new("curl");
    let listed = |var: &str| (var == "NO_PROXY").then(|| "internal.example".into());
    custom("proxy.example:8080").apply_static(&mut command, listed);
    let bypass = variable(&command, "no_proxy", &listed);
    assert_eq!(bypass.as_deref(), Some(OsStr::new("internal.example")));

    let mut command = Command::new("curl");
    custom("proxy").apply_static(&mut command, inherited);
    assert_eq!(command.get_envs().count(), 0);
}

#[test]
fn manager_fails_explicitly_when_ssh_enabled_but_not_ready() {
    let mut manager = Manager::new();
    let config = Config {
        network_ssh_proxy: winc_config::SshProxy {
            enabled: Some(true),
            host: Some("jump-box".to_owned()),
            auto_start: Some(false),
            ..Default::default()
        },
        ..Config::default()
    };
    manager.configure(&config);
    assert!(matches!(
        manager.policy(Some(Scope::Agent)),
        ProxyPolicy::Unavailable(_)
    ));
    assert!(matches!(
        manager.policy(Some(Scope::Git)),
        ProxyPolicy::Unavailable(_)
    ));
    assert!(matches!(
        manager.policy(Some(Scope::Terminal)),
        ProxyPolicy::Unavailable(_)
    ));

    // 关闭某个作用域后返回 Clear，即使隧道未就绪也不强行报错。
    let disabled_agent = Config {
        network_proxy_agent: Some(false),
        ..config
    };
    manager.configure(&disabled_agent);
    assert_eq!(manager.policy(Some(Scope::Agent)), ProxyPolicy::Clear);
    manager.shutdown();
}

#[test]
fn apply_policy_set_strips_stale_proxy_vars_before_writing() {
    let mut command = Command::new("git");
    command.env("ALL_PROXY", "http://127.0.0.1:50847");
    command.env("all_proxy", "http://127.0.0.1:50847");
    command.env("NO_PROXY", "stale.invalid");
    let vars = vec![
        (OsString::from("http_proxy"), OsString::from("http://127.0.0.1:18080")),
        (OsString::from("HTTP_PROXY"), OsString::from("http://127.0.0.1:18080")),
    ];
    apply_policy(&mut command, ProxyPolicy::Set(vars)).unwrap();
    let get = |name: &str| {
        command
            .get_envs()
            .filter(|(k, _)| *k == OsStr::new(name))
            .last()
            .map(|(_, v)| v.map(OsStr::to_os_string))
    };
    assert_eq!(get("ALL_PROXY"), Some(None));
    assert_eq!(get("all_proxy"), Some(None));
    assert_eq!(get("NO_PROXY"), Some(None));
    assert_eq!(
        get("HTTP_PROXY"),
        Some(Some(OsString::from("http://127.0.0.1:18080")))
    );
    assert_eq!(
        get("http_proxy"),
        Some(Some(OsString::from("http://127.0.0.1:18080")))
    );
}

#[test]
fn redact_url_strips_credentials() {
    assert_eq!(
        redact_url("socks5h://alice:s3cr3t@127.0.0.1:1080/"),
        "socks5h://127.0.0.1:1080"
    );
    assert_eq!(
        redact_url("http://127.0.0.1:7890/"),
        "http://127.0.0.1:7890"
    );
}

/// 启动一个最小化 mock SOCKS5 服务端：
/// - 若 `require_auth` 为 `Some((u, p))`，要求 RFC 1929 鉴权；
/// - 收到 CONNECT 后记录目标主机类型（ATYP）与地址，然后直接转连本机 `forward_addr` 并回显。
fn spawn_mock_socks5(
    require_auth: Option<(&'static str, &'static str)>,
    forward_addr: std::net::SocketAddr,
    domain_seen: Arc<AtomicUsize>,
    stopped: Arc<AtomicBool>,
) -> (u16, thread::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        for stream in listener.incoming() {
            if stopped.load(Ordering::Relaxed) {
                break;
            }
            let Ok(mut client) = stream else {
                continue;
            };
            let domain_seen = Arc::clone(&domain_seen);
            thread::spawn(move || {
                let mut header = [0u8; 2];
                if client.read_exact(&mut header).is_err() || header[0] != 0x05 {
                    return;
                }
                let mut methods = vec![0u8; usize::from(header[1])];
                if client.read_exact(&mut methods).is_err() {
                    return;
                }
                if let Some((eu, ep)) = require_auth {
                    if !methods.contains(&0x02) {
                        let _ = client.write_all(&[0x05, 0xFF]);
                        return;
                    }
                    let _ = client.write_all(&[0x05, 0x02]);
                    let mut v = [0u8; 2];
                    if client.read_exact(&mut v).is_err() || v[0] != 0x01 {
                        return;
                    }
                    let mut u = vec![0u8; usize::from(v[1])];
                    if client.read_exact(&mut u).is_err() {
                        return;
                    }
                    let mut pl = [0u8; 1];
                    if client.read_exact(&mut pl).is_err() {
                        return;
                    }
                    let mut p = vec![0u8; usize::from(pl[0])];
                    if client.read_exact(&mut p).is_err() {
                        return;
                    }
                    if u != eu.as_bytes() || p != ep.as_bytes() {
                        let _ = client.write_all(&[0x01, 0x01]);
                        return;
                    }
                    let _ = client.write_all(&[0x01, 0x00]);
                } else {
                    let _ = client.write_all(&[0x05, 0x00]);
                }
                let mut req = [0u8; 4];
                if client.read_exact(&mut req).is_err() || req[0] != 0x05 || req[1] != 0x01 {
                    return;
                }
                match req[3] {
                    0x01 => {
                        let mut skip = [0u8; 6];
                        if client.read_exact(&mut skip).is_err() {
                            return;
                        }
                    }
                    0x03 => {
                        domain_seen.fetch_add(1, Ordering::SeqCst);
                        let mut len = [0u8; 1];
                        if client.read_exact(&mut len).is_err() {
                            return;
                        }
                        let mut skip = vec![0u8; usize::from(len[0]) + 2];
                        if client.read_exact(&mut skip).is_err() {
                            return;
                        }
                    }
                    0x04 => {
                        let mut skip = [0u8; 18];
                        if client.read_exact(&mut skip).is_err() {
                            return;
                        }
                    }
                    _ => return,
                }
                let Ok(upstream) = TcpStream::connect(forward_addr) else {
                    let _ = client.write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0]);
                    return;
                };
                let _ = client.write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0]);
                bridge::relay_for_test(client, upstream);
            });
        }
    });
    (port, handle)
}

#[test]
fn socks_to_http_bridge_supports_connect_auth_and_plain_http() {
    // 1. 本地目标回显/HTTP 服务
    let target = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let target_addr = target.local_addr().unwrap();
    let stop_target = Arc::new(AtomicBool::new(false));
    let stop_t = Arc::clone(&stop_target);
    let target_thread = thread::spawn(move || {
        for stream in target.incoming() {
            if stop_t.load(Ordering::Relaxed) {
                break;
            }
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 1024];
            let Ok(n) = s.read(&mut buf) else { continue };
            let req = String::from_utf8_lossy(&buf[..n]);
            if req.starts_with("GET /hello HTTP/1.1") {
                assert!(!req.to_ascii_lowercase().contains("proxy-authorization"));
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nworld");
            } else {
                let _ = s.write_all(&buf[..n]);
            }
        }
    });

    // 2. 启动带认证的 mock SOCKS5
    let domains = Arc::new(AtomicUsize::new(0));
    let stop_socks = Arc::new(AtomicBool::new(false));
    let (socks_port, socks_thread) = spawn_mock_socks5(
        Some(("alice", "p@ss")),
        target_addr,
        Arc::clone(&domains),
        Arc::clone(&stop_socks),
    );

    let upstream = Upstream::parse(&format!("socks5h://alice:p%40ss@127.0.0.1:{socks_port}")).unwrap();
    let mut bridge = Bridge::start(upstream).unwrap();
    let bridge_addr = format!("127.0.0.1:{}", bridge.port());

    // 测试 CONNECT 隧道 + 域名 ATYP=0x03 远端解析
    let mut c = TcpStream::connect(&bridge_addr).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    c.write_all(b"CONNECT example.internal:443 HTTP/1.1\r\nHost: example.internal:443\r\n\r\n")
        .unwrap();
    let mut resp = [0u8; 128];
    let n = c.read(&mut resp).unwrap();
    let head = std::str::from_utf8(&resp[..n]).unwrap();
    assert!(head.starts_with("HTTP/1.1 200"), "got: {head}");
    c.write_all(b"ping-tunnel").unwrap();
    let n = c.read(&mut resp).unwrap();
    assert_eq!(&resp[..n], b"ping-tunnel");
    drop(c);

    // 测试普通 HTTP 请求转发及 Proxy-Authorization 剥离
    let mut c = TcpStream::connect(&bridge_addr).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    c.write_all(
        b"GET http://example.internal/hello HTTP/1.1\r\nHost: example.internal\r\nProxy-Authorization: Basic secret\r\nProxy-Connection: keep-alive\r\n\r\n",
    )
    .unwrap();
    let mut out = String::new();
    c.read_to_string(&mut out).unwrap();
    assert!(out.starts_with("HTTP/1.1 200 OK"), "got: {out}");
    assert!(out.ends_with("world"), "got: {out}");
    assert_eq!(domains.load(Ordering::SeqCst), 2);

    // 测试上游不可达返回 502 Bad Gateway
    bridge.update(Upstream::local_socks(1));
    let mut c = TcpStream::connect(&bridge_addr).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    c.write_all(b"CONNECT example.internal:443 HTTP/1.1\r\n\r\n")
        .unwrap();
    let mut err_resp = String::new();
    c.read_to_string(&mut err_resp).unwrap();
    assert!(err_resp.starts_with("HTTP/1.1 502"), "got: {err_resp}");

    bridge.stop();
    stop_socks.store(true, Ordering::Relaxed);
    stop_target.store(true, Ordering::Relaxed);
    let _ = TcpStream::connect(("127.0.0.1", socks_port));
    let _ = TcpStream::connect(target_addr);
    let _ = socks_thread.join();
    let _ = target_thread.join();
}

#[cfg(unix)]
#[test]
fn ssh_tunnel_reports_permanent_auth_failure_without_looping() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("winc-ssh-proxy-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake-ssh.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\necho 'Permission denied (publickey).' >&2\nexit 255\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let notified = Arc::new(AtomicUsize::new(0));
    let n = Arc::clone(&notified);
    let spec = SshSpec {
        host: "fake-host".to_owned(),
        port: None,
        extra_args: Vec::new(),
        program: script,
    };
    let mut tunnel = SshTunnel::start(
        spec,
        Arc::new(move || {
            n.fetch_add(1, Ordering::SeqCst);
        }),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let state = loop {
        let s = tunnel.state();
        if matches!(s, SshState::Failed { .. }) || Instant::now() >= deadline {
            break s;
        }
        thread::sleep(Duration::from_millis(50));
    };
    tunnel.stop();
    let _ = std::fs::remove_dir_all(&dir);

    match state {
        SshState::Failed { error } => {
            assert!(error.contains("Permission denied"), "got: {error}");
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert!(notified.load(Ordering::SeqCst) >= 1);
}

#[test]
fn managed_bridge_survives_twenty_reconnects_without_ui_polling() {
    let target = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let counts = [Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0))];
    let servers = counts.each_ref().map(|count| {
        spawn_mock_socks5(
            None,
            target.local_addr().unwrap(),
            count.clone(),
            stop.clone(),
        )
    });
    let mut m = Manager::new();
    m.settings.ssh_enabled = true;
    m.settings.socks_to_http = true;
    m.settings.ssh_host = Some("test".into());
    m.tunnel = Some(SshTunnel::simulated(servers[0].0));
    let port = m.status().bridge_port.unwrap();
    let request = || {
        let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        c.write_all(b"CONNECT test.invalid:443 HTTP/1.1\r\nHost: test.invalid\r\n\r\n")
            .unwrap();
        c
    };
    let mut response = [0u8; 12];
    for i in 1..=20 {
        m.tunnel.as_ref().unwrap().simulate(SshState::Reconnecting {
            port: servers[(i - 1) % 2].0,
            attempt: 1,
            error: "test".into(),
        });
        assert_eq!(m.status().bridge_port, Some(port));
        assert!(matches!(m.policy(None), ProxyPolicy::Unavailable(_)));
        if i == 1 {
            request().read_exact(&mut response).unwrap();
            assert_eq!(&response, b"HTTP/1.1 503");
        }
        let mut c = request();
        m.tunnel.as_ref().unwrap().simulate(SshState::Ready {
            port: servers[i % 2].0,
        });
        c.read_exact(&mut response).unwrap();
        assert_eq!(&response, b"HTTP/1.1 200");
        drop(target.accept().unwrap());
        assert_eq!(counts[i % 2].load(Ordering::SeqCst), i.div_ceil(2));
    }
    m.disconnect_ssh();
    assert!(m.status().bridge_port.is_none());
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    stop.store(true, Ordering::Relaxed);
    for (port, handle) in servers {
        let _ = TcpStream::connect(("127.0.0.1", port));
        handle.join().unwrap();
    }
}
