//! 构建脚本：跟踪 `locales/` 目录及其下所有 `.ftl` 文件，确保修改语言包后自动重新编译。

use std::fs;
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let locales_dir = Path::new("locales");
    println!("cargo:rerun-if-changed={}", locales_dir.display());
    if locales_dir.is_dir() {
        watch_dir(locales_dir);
    }
}

fn watch_dir(dir: &Path) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("读取目录 {} 失败：{e}", dir.display()))
        .map(|entry| {
            entry
                .unwrap_or_else(|e| panic!("读取目录项 {} 失败：{e}", dir.display()))
                .path()
        })
        .collect();
    entries.sort();

    for path in entries {
        if path.is_dir() {
            println!("cargo:rerun-if-changed={}", path.display());
            watch_dir(&path);
        } else if path.extension().is_some_and(|ext| ext == "ftl") {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}
