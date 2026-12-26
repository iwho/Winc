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
    let mut state_path = ade_state_path();
    let mut discovery_path = default_discovery_path();

    let mut args = std::env::args().skip(1);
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
        RuntimeConfig { state_path },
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
