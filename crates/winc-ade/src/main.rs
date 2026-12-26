//! `winc-ade` 可执行文件的入口。

// 不加时 Windows 每次启动 winc-ade 都会另开一个控制台窗口。
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("workspaces") {
        match winc_ade_runtime::run_workspaces_cli(&args[1..]) {
            Ok(json) => {
                println!("{json}");
                return;
            }
            Err(err) => {
                eprintln!("winc-ade workspaces: {err}");
                std::process::exit(1);
            }
        }
    }
    if args.first().map(String::as_str) == Some("dispatch") {
        match winc_ade_runtime::run_dispatch_cli(&args[1..]) {
            Ok(json) => {
                println!("{json}");
                return;
            }
            Err(err) => {
                eprintln!("winc-ade dispatch: {err}");
                std::process::exit(1);
            }
        }
    }
    let options = winc_ade_app::shell_options();
    winc_app::run_with_shell(Some(options), Some(winc_ade_app::shell_factory()));
}
