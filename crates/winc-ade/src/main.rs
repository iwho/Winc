//! `winc-ade` 可执行文件的入口。

// 不加时 Windows 每次启动 winc-ade 都会另开一个控制台窗口。
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
#[allow(unsafe_code)] // 仅 CLI 子命令按需附加父控制台，保持 GUI 启动无黑框
fn attach_parent_console() {
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
    }
    // 仅在 CLI 子命令下按需附加父控制台，避免 GUI 启动弹出黑框。
    // SAFETY: AttachConsole takes a process identifier, retains no pointers, and its failure is harmless.
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("workspaces") {
        #[cfg(windows)]
        attach_parent_console();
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
        #[cfg(windows)]
        attach_parent_console();
        let result = match args.get(1).map(String::as_str) {
            Some("status") => winc_ade_runtime::run_dispatch_status_cli(&args[2..]),
            Some("cancel") => winc_ade_runtime::run_dispatch_cancel_cli(&args[2..]),
            Some("retry") => winc_ade_runtime::run_dispatch_retry_cli(&args[2..]),
            _ => winc_ade_runtime::run_dispatch_cli(&args[1..]),
        };
        match result {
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
    if args.first().map(String::as_str) == Some("item") {
        #[cfg(windows)]
        attach_parent_console();
        match winc_ade_runtime::run_item_cli(&args[1..]) {
            Ok(json) => {
                println!("{json}");
                return;
            }
            Err(err) => {
                eprintln!("winc-ade item: {err}");
                std::process::exit(1);
            }
        }
    }
    if args.first().map(String::as_str) == Some("bot") {
        #[cfg(windows)]
        attach_parent_console();
        match winc_ade_runtime::run_bot_cli(&args[1..]) {
            Ok(json) => {
                println!("{json}");
                return;
            }
            Err(err) => {
                eprintln!("winc-ade bot: {err}");
                std::process::exit(1);
            }
        }
    }
    if args.first().map(String::as_str) == Some("schedule") {
        #[cfg(windows)]
        attach_parent_console();
        match winc_ade_runtime::run_schedule_cli(&args[1..]) {
            Ok(json) => {
                println!("{json}");
                return;
            }
            Err(err) => {
                eprintln!("winc-ade schedule: {err}");
                std::process::exit(1);
            }
        }
    }
    let options = winc_ade_app::shell_options();
    winc_app::run_with_shell(Some(options), Some(winc_ade_app::shell_factory()));
}
