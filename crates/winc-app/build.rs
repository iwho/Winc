//! 为「关于」页生成 UTC 构建时间。

use chrono::{DateTime, Utc};
use std::time::SystemTime;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");

    let timestamp = match std::env::var("SOURCE_DATE_EPOCH") {
        Ok(epoch) => epoch
            .parse()
            .ok()
            .and_then(|seconds| DateTime::from_timestamp(seconds, 0))
            .expect("SOURCE_DATE_EPOCH 必须是有效的 Unix 秒数"),
        Err(std::env::VarError::NotPresent) => DateTime::<Utc>::from(SystemTime::now()),
        Err(error) => panic!("读取 SOURCE_DATE_EPOCH 失败：{error}"),
    };
    println!(
        "cargo:rustc-env=WINC_BUILD_TIME={}",
        timestamp.format("%Y-%m-%d %H:%M:%S UTC")
    );
}
