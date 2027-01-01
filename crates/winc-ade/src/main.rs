//! `krabo` 主程序入口。

// 不加时 Windows 每次启动都会另开一个控制台窗口。
#![cfg_attr(windows, windows_subsystem = "windows")]

mod entry;

fn main() {
    entry::run(env!("CARGO_BIN_NAME"));
}
