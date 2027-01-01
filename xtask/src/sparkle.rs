//! 应用内更新用的 Sparkle：下载固定版本、校验、放进应用包，以及 `Info.plist` 里的更新配置。
//!
//! 发布包按 [`VERSION`] 和 `SHA256` 固定，下载到 `target/sparkle/<版本>/`，校验不通过时不解压。
//! 更新通道和公钥取自环境变量 `WINC_UPDATE_CHANNELS`、`WINC_UPDATE_PUBLIC_KEY`；两者缺一时
//! 应用不检查更新，应用包中仍然包含框架。

use std::path::PathBuf;
use std::process::Command;

use crate::{root, run};

/// 固定使用的 Sparkle 版本（发布包文件名与 [`SHA256`] 都按它确定）。
pub const VERSION: &str = "2.10.1";

/// `Sparkle-<版本>.tar.xz` 的 SHA-256。
const SHA256: &str = "1a856d2a9edb8e628de88121d7be04cf0e2167f8641650b78fca00b14244cf27";

/// 返回解压好的发布包目录；目录不存在时先下载、校验并解压。
///
/// 目录中有 `Sparkle.framework` 和 `bin/` 下的 `generate_keys`、`sign_update`、
/// `generate_appcast`。
///
/// # Errors
///
/// 下载失败、SHA-256 不匹配或解压失败时返回原因。
pub fn unpacked() -> Result<PathBuf, String> {
    let dir = root().join("target/sparkle").join(VERSION);
    let unpacked = dir.join("x");
    if unpacked.join("Sparkle.framework").is_dir() {
        return Ok(unpacked);
    }
    let io = |e: std::io::Error| e.to_string();
    std::fs::create_dir_all(&dir).map_err(io)?;
    let archive = dir.join(format!("Sparkle-{VERSION}.tar.xz"));
    if !archive.is_file() {
        let url = format!(
            "https://github.com/sparkle-project/Sparkle/releases/download/{VERSION}/Sparkle-{VERSION}.tar.xz"
        );
        println!("下载 {url}");
        let partial = dir.join("download.part");
        run(Command::new("curl")
            .args(["--fail", "--location", "--silent", "--show-error", "-o"])
            .arg(&partial)
            .arg(&url))?;
        std::fs::rename(&partial, &archive).map_err(io)?;
    }
    let output = Command::new("shasum")
        .args(["-a", "256"])
        .arg(&archive)
        .output()
        .map_err(|e| format!("无法运行 shasum：{e}"))?;
    let digest = String::from_utf8_lossy(&output.stdout);
    if digest.split_whitespace().next() != Some(SHA256) {
        // 校验不通过的文件已无法使用，移除后下次运行时重新下载。
        let _ = std::fs::remove_file(&archive);
        return Err(format!("{} 的 SHA-256 不对，已删除", archive.display()));
    }
    let _ = std::fs::remove_dir_all(&unpacked);
    std::fs::create_dir_all(&unpacked).map_err(io)?;
    run(Command::new("tar")
        .arg("-xJf")
        .arg(&archive)
        .arg("-C")
        .arg(&unpacked))?;
    Ok(unpacked)
}

/// 应用内更新的配置：各通道的地址前缀和签名公钥。
#[cfg(test)]
#[derive(Debug, Default)]
pub struct UpdateConfig {
    /// 各更新通道的名字与地址前缀，地址前缀不以 `/` 结尾。
    pub channels: Vec<(String, String)>,
    /// Sparkle 的签名公钥（Ed25519，`generate_keys` 输出的 Base64）。
    pub public_key: String,
}

#[cfg(test)]
impl UpdateConfig {
    /// 创建按 `键=值` 格式的文本 `text` 解析出的更新配置。
    ///
    /// `env` 按名字返回环境变量的值，非空时优先于 `text` 中的同名项。
    fn parse(text: &str, env: impl Fn(&str) -> Option<String>) -> UpdateConfig {
        let value = |key: &str| {
            env(key).unwrap_or_else(|| {
                text.lines()
                    .filter_map(|line| line.trim().split_once('='))
                    .find(|(k, _)| k.trim() == key)
                    .map(|(_, v)| v.trim().trim_matches('"').to_owned())
                    .unwrap_or_default()
            })
        };
        let channels = value("WINC_UPDATE_CHANNELS")
            .split_whitespace()
            .filter_map(|pair| pair.split_once('='))
            .map(|(name, base)| (name.to_owned(), base.trim_end_matches('/').to_owned()))
            .collect();
        UpdateConfig {
            channels,
            public_key: value("WINC_UPDATE_PUBLIC_KEY"),
        }
    }

    /// 是否同时配好了通道和公钥（应用据此检查更新）。
    pub fn enabled(&self) -> bool {
        !self.channels.is_empty() && !self.public_key.is_empty()
    }
}

#[cfg(test)]
mod tests;
