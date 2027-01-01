//! 内容摘要的计算和写法。

use std::fmt::Write as _;

use sha2::{Digest, Sha256};

/// 返回内容 `bytes` 的 SHA-256，小写十六进制。
pub(crate) fn sha256(bytes: impl AsRef<[u8]>) -> String {
    hex(Sha256::digest(bytes))
}

/// 返回 `bytes` 的小写十六进制写法。
pub(crate) fn hex(bytes: impl AsRef<[u8]>) -> String {
    let bytes = bytes.as_ref();
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}
