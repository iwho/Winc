//! `winc-aded` 独立回环守护进程入口。
//!
//! 用法：
//! `winc-aded [--state <ade-state.json>] [--discovery <winc-aded.json>]`

use std::path::PathBuf;
use std::sync::Arc;

use winc_ade_runtime::{
    DaemonServer, DefaultProviderFactory, RuntimeConfig, ade_state_path, default_discovery_path,
};

fn main() {
    if let Err(err) = winc_ade_runtime::migrate_legacy_data() {
        eprintln!("winc-aded: legacy data migration failed: {err}");
    }
    let mut state_path = ade_state_path();
    let mut discovery_path = default_discovery_path();

    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if raw_args.first().map(String::as_str) == Some("workspaces") {
        match winc_ade_runtime::run_workspaces_cli(&raw_args[1..]) {
            Ok(json) => {
                println!("{json}");
                return;
            }
            Err(err) => {
                eprintln!("winc-aded workspaces: {err}");
                std::process::exit(1);
            }
        }
    }
    if raw_args.first().map(String::as_str) == Some("dispatch") {
        match winc_ade_runtime::run_dispatch_cli(&raw_args[1..]) {
            Ok(json) => {
                println!("{json}");
                return;
            }
            Err(err) => {
                eprintln!("winc-aded dispatch: {err}");
                std::process::exit(1);
            }
        }
    }
    if raw_args.first().map(String::as_str) == Some("bot") {
        match winc_ade_runtime::run_bot_cli(&raw_args[1..]) {
            Ok(json) => {
                println!("{json}");
                return;
            }
            Err(err) => {
                eprintln!("winc-aded bot: {err}");
                std::process::exit(1);
            }
        }
    }

    let mut args = raw_args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--state" => {
                if let Some(p) = args.next() {
                    state_path = Some(PathBuf::from(p));
                }
            }
            "--discovery" => {
                if let Some(p) = args.next() {
                    discovery_path = Some(PathBuf::from(p));
                }
            }
            other => {
                eprintln!("winc-aded: unknown argument '{other}'");
                std::process::exit(2);
            }
        }
    }

    let server = match DaemonServer::bind(
        RuntimeConfig {
            state_path,
            ..RuntimeConfig::default()
        },
        discovery_path,
        Arc::new(DefaultProviderFactory),
    ) {
        Ok(server) => server,
        Err(err) => {
            eprintln!("winc-aded: failed to bind: {err}");
            std::process::exit(1);
        }
    };
    eprintln!("winc-aded: listening on {}", server.local_addr());
    server.run_until_shutdown();
}
