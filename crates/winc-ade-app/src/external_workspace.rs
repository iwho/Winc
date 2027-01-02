//! 外部文件临时项目工作区（仅在内存中维护）。

use super::*;

/// 外部文件临时项目工作区（仅在内存中维护，不写入持久化项目列表）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExternalWorkspace {
    /// 已打开的外部文件路径列表（按打开顺序去重保存）。
    pub files: Vec<PathBuf>,
    /// 当前激活的外部文件路径。
    pub active_file: Option<PathBuf>,
    /// 左侧导航中的临时项目列表是否折叠。
    pub collapsed: bool,
}

/// 比较两个外部文件路径是否相同（Windows 下忽略大小写与分隔符差异）。
#[must_use]
pub fn external_paths_equal(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(windows)]
    {
        let norm = |p: &Path| {
            p.to_string_lossy()
                .replace('/', "\\")
                .trim_start_matches(r"\\?\")
                .to_ascii_lowercase()
        };
        norm(a) == norm(b)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

impl ExternalWorkspace {
    /// 添加或激活一组外部文件（按路径去重，保留打开顺序）。
    pub fn add_files(&mut self, paths: &[PathBuf]) {
        for path in paths {
            if let Some(existing) = self.files.iter().find(|p| external_paths_equal(p, path)) {
                self.active_file = Some(existing.clone());
            } else {
                self.files.push(path.clone());
                self.active_file = Some(path.clone());
            }
        }
    }

    /// 根据宿主当前实际打开的外部文件标签同步临时项目文件列表。
    pub fn sync_files(&mut self, open_paths: &[PathBuf]) {
        self.files
            .retain(|p| open_paths.iter().any(|open| external_paths_equal(p, open)));
        for path in open_paths {
            if !self.files.iter().any(|p| external_paths_equal(p, path)) {
                self.files.push(path.clone());
            }
        }
        if self
            .active_file
            .as_ref()
            .is_some_and(|active| !self.files.iter().any(|p| external_paths_equal(p, active)))
        {
            self.active_file = self.files.last().cloned();
        }
    }
}

