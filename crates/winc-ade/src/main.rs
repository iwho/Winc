//! `winc-ade` 可执行文件的入口。

// 不加时 Windows 每次启动 winc-ade 都会另开一个控制台窗口。
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    let options = winc_ade_app::shell_options();
    winc_app::run_with_shell(Some(options), Some(winc_ade_app::shell_factory()));
}
