//! 构建脚本：复用 `winc` 的图标资源打包逻辑，把图标嵌入 Windows 的 `krabo.exe`。

#[path = "../winc/build_icon.rs"]
mod build_icon;

use std::env::var;
use std::path::Path;

/// 图标组的资源编号，运行时按此编号加载窗口图标（见 `App::resumed`）。
const ICON_GROUP: u16 = 1;
/// 应用图标的路径，相对于本 crate 的目录。
const ICO: &str = "../../xtask/assets/krabo/krabo.ico";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../winc/build_icon.rs");
    println!("cargo:rerun-if-changed={ICO}");

    let msvc = var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows")
        && var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc");
    if !msvc {
        return;
    }
    let ico = std::fs::read(ICO).expect("读取应用图标");
    let version = winc_version_str();
    let res = build_icon::app_resources(&ico, ICON_GROUP, &version).expect("解析应用图标");
    let out = Path::new(&var("OUT_DIR").expect("Cargo 总是设置 OUT_DIR")).join("krabo.res");
    std::fs::write(&out, res).expect("写入资源文件");
    println!("cargo:rustc-link-arg-bin=krabo={}", out.display());
}

fn winc_version_str() -> String {
    println!("cargo:rerun-if-changed=../../VERSION");
    std::fs::read_to_string("../../VERSION")
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|_| "0.0.0".to_owned())
}
