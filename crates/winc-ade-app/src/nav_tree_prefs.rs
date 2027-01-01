//! 左侧导航树手动折叠/展开偏好的本机持久化。
//!
//! 仅记录用户的显式切换偏好（项目总组、单个项目、Bot 总组、单个 Bot、工作树会话列表），
//! 与运行时临时展开（运行中会话自动展开、派工展开、搜索过滤展开等）严格隔离，避免临时状态覆盖手动偏好。

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use winc_ade_runtime::ade_state_path;
use winc_config::Json;
use winc_config::files::{create_temporary, replace_file, sync_dir, sync_file};

use crate::draw::same_path;

/// 当前 `ade-nav-tree.json` 格式版本号。
const SCHEMA_VERSION: u32 = 1;

/// 无记录或旧配置时，Bots 总组默认展开。
pub(crate) const DEFAULT_BOTS_COLLAPSED: bool = false;
/// 无记录或旧配置时，项目总组默认展开。
pub(crate) const DEFAULT_PROJECTS_COLLAPSED: bool = false;
/// 无记录或旧配置时，单个项目默认展开。
#[cfg(test)]
pub(crate) const DEFAULT_PROJECT_COLLAPSED: bool = false;
/// 无记录或旧配置时，单个 Bot 默认折叠。
pub(crate) const DEFAULT_BOT_COLLAPSED: bool = true;
/// 无记录或旧配置时，工作树会话列表默认折叠。
#[cfg(test)]
pub(crate) const DEFAULT_WORKTREE_EXPANDED: bool = false;

/// 返回默认的 `ade-nav-tree.json` 路径（与 `ade-state.json` 同目录）。
pub(crate) fn nav_tree_prefs_path() -> Option<PathBuf> {
    ade_state_path().map(|p| p.with_file_name("ade-nav-tree.json"))
}

/// 左侧导航树的手动折叠/展开偏好集合。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NavTreePrefs {
    /// Bots 总组是否折叠（`None` 表示沿用默认展开）。
    pub(crate) bots_collapsed: Option<bool>,
    /// 项目总组是否折叠（`None` 表示沿用默认展开）。
    pub(crate) projects_collapsed: Option<bool>,
    /// 按项目根路径记录的手动折叠状态（`true` 为折叠，`false` 为展开）。
    pub(crate) project_collapsed: BTreeMap<PathBuf, bool>,
    /// 按 Bot ID 记录的手动折叠状态（`true` 为折叠，`false` 为展开）。
    pub(crate) bot_collapsed: BTreeMap<String, bool>,
    /// 按工作树路径记录的手动展开状态（`true` 为展开，`false` 为折叠）。
    pub(crate) worktree_expanded: BTreeMap<PathBuf, bool>,
}

impl NavTreePrefs {
    /// 返回 Bots 总组初始折叠状态。
    pub(crate) fn bots_collapsed(&self) -> bool {
        self.bots_collapsed.unwrap_or(DEFAULT_BOTS_COLLAPSED)
    }

    /// 返回项目总组初始折叠状态。
    pub(crate) fn projects_collapsed(&self) -> bool {
        self.projects_collapsed
            .unwrap_or(DEFAULT_PROJECTS_COLLAPSED)
    }

    /// 记录 Bots 总组的手动折叠偏好。
    pub(crate) fn set_bots_collapsed(&mut self, collapsed: bool) {
        self.bots_collapsed = Some(collapsed);
    }

    /// 记录项目总组的手动折叠偏好。
    pub(crate) fn set_projects_collapsed(&mut self, collapsed: bool) {
        self.projects_collapsed = Some(collapsed);
    }

    /// 查询指定项目路径的手动折叠偏好；未记录时返回 `None`。
    #[cfg(test)]
    pub(crate) fn project_collapsed(&self, path: &Path) -> Option<bool> {
        self.project_collapsed
            .iter()
            .find(|(saved, _)| same_path(saved, path))
            .map(|(_, &collapsed)| collapsed)
    }

    /// 记录指定项目路径的手动折叠偏好，按等价路径去重。
    pub(crate) fn set_project_collapsed(&mut self, path: &Path, collapsed: bool) {
        let key = normalize_stored_path(path);
        if key.as_os_str().is_empty() {
            return;
        }
        self.project_collapsed
            .retain(|saved, _| !same_path(saved, &key));
        self.project_collapsed.insert(key, collapsed);
    }

    /// 查询指定 Bot ID 的手动折叠偏好；未记录时返回 `None`。
    pub(crate) fn bot_collapsed(&self, bot_id: &str) -> Option<bool> {
        self.bot_collapsed.get(bot_id).copied()
    }

    /// 记录指定 Bot ID 的手动折叠偏好。
    pub(crate) fn set_bot_collapsed(&mut self, bot_id: &str, collapsed: bool) {
        if bot_id.is_empty() {
            return;
        }
        self.bot_collapsed.insert(bot_id.to_owned(), collapsed);
    }

    /// 删除指定 Bot ID 的记录，返回是否有条目被移除。
    pub(crate) fn remove_bot(&mut self, bot_id: &str) -> bool {
        self.bot_collapsed.remove(bot_id).is_some()
    }

    /// 查询指定工作树路径的手动展开偏好；未记录时返回 `None`。
    #[cfg(test)]
    pub(crate) fn worktree_expanded(&self, path: &Path) -> Option<bool> {
        self.worktree_expanded
            .iter()
            .find(|(saved, _)| same_path(saved, path))
            .map(|(_, &expanded)| expanded)
    }

    /// 记录指定工作树路径的手动展开偏好，按等价路径去重。
    pub(crate) fn set_worktree_expanded(&mut self, path: &Path, expanded: bool) {
        let key = normalize_stored_path(path);
        if key.as_os_str().is_empty() {
            return;
        }
        self.worktree_expanded
            .retain(|saved, _| !same_path(saved, &key));
        self.worktree_expanded.insert(key, expanded);
    }

    /// 根据已保存的手动偏好生成启动时的折叠项目集合。
    pub(crate) fn initial_collapsed_projects(&self) -> BTreeSet<PathBuf> {
        self.project_collapsed
            .iter()
            .filter(|(_, collapsed)| **collapsed)
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// 根据已保存的手动偏好生成启动时的展开工作树集合。
    pub(crate) fn initial_expanded_worktrees(&self) -> BTreeSet<PathBuf> {
        self.worktree_expanded
            .iter()
            .filter(|(_, expanded)| **expanded)
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// 编码为 JSON 对象。
    pub(crate) fn encode(&self) -> Json {
        let mut fields = vec![("version", Json::Number(f64::from(SCHEMA_VERSION)))];
        if let Some(v) = self.bots_collapsed {
            fields.push(("botsCollapsed", Json::Bool(v)));
        }
        if let Some(v) = self.projects_collapsed {
            fields.push(("projectsCollapsed", Json::Bool(v)));
        }
        let project_collapsed = Json::object(
            self.project_collapsed
                .iter()
                .map(|(p, &v)| (p.to_string_lossy().into_owned(), Json::Bool(v))),
        );
        fields.push(("projectCollapsed", project_collapsed));
        let bot_collapsed = Json::object(
            self.bot_collapsed
                .iter()
                .map(|(id, &v)| (id.clone(), Json::Bool(v))),
        );
        fields.push(("botCollapsed", bot_collapsed));
        let worktree_expanded = Json::object(
            self.worktree_expanded
                .iter()
                .map(|(p, &v)| (p.to_string_lossy().into_owned(), Json::Bool(v))),
        );
        fields.push(("worktreeExpanded", worktree_expanded));
        Json::object(fields)
    }

    /// 从 JSON 解码；缺失字段、未知字段或类型不合法的条目按默认忽略，兼容旧配置。
    pub(crate) fn decode(json: &Json) -> Self {
        let mut prefs = Self::default();
        if json.as_object().is_none() {
            return prefs;
        }
        prefs.bots_collapsed = json.get("botsCollapsed").and_then(Json::as_bool);
        prefs.projects_collapsed = json.get("projectsCollapsed").and_then(Json::as_bool);
        if let Some(map) = json.get("projectCollapsed").and_then(Json::as_object) {
            for (k, v) in map {
                if let Some(collapsed) = v.as_bool() {
                    prefs.set_project_collapsed(Path::new(k), collapsed);
                }
            }
        }
        if let Some(map) = json.get("botCollapsed").and_then(Json::as_object) {
            for (k, v) in map {
                if let Some(collapsed) = v.as_bool() {
                    prefs.set_bot_collapsed(k, collapsed);
                }
            }
        }
        if let Some(map) = json.get("worktreeExpanded").and_then(Json::as_object) {
            for (k, v) in map {
                if let Some(expanded) = v.as_bool() {
                    prefs.set_worktree_expanded(Path::new(k), expanded);
                }
            }
        }
        prefs
    }

    /// 从本地文件读取；文件不存在、读取失败或格式损坏时退回默认值。
    pub(crate) fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        Json::parse(&text)
            .map(|json| Self::decode(&json))
            .unwrap_or_default()
    }

    /// 原子写入到本地文件（临时文件 + sync + 替换）。
    pub(crate) fn save(&self, path: &Path) -> std::io::Result<()> {
        let dir = path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let name = path
            .file_name()
            .map_or(Cow::Borrowed("ade-nav-tree.json"), |n| n.to_string_lossy());
        let mut text = self.encode().write(0);
        text.push('\n');
        let (temp, mut file) = create_temporary(dir, &name, false)?;
        let result = (|| {
            file.write_all(text.as_bytes())?;
            sync_file(&file)?;
            replace_file(&temp, path)?;
            sync_dir(dir);
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        result
    }
}

/// 去除多余尾部分隔符（保留根目录 `/` 或盘符根 `C:\`），保证持久化键与 `same_path` 一致。
fn normalize_stored_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return PathBuf::new();
    }
    let bytes = trimmed.as_bytes();
    let is_windows_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\');
    if is_windows_drive {
        let rest = trimmed[3..].trim_end_matches(['/', '\\']);
        if rest.is_empty() {
            return PathBuf::from(&trimmed[..3]);
        }
        return PathBuf::from(format!("{}{}", &trimmed[..3], rest));
    }
    if trimmed.bytes().all(|b| b == b'/' || b == b'\\') {
        return PathBuf::from(&trimmed[..1]);
    }
    PathBuf::from(trimmed.trim_end_matches(['/', '\\']))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_prefs_file(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir()
            .join(format!("ade-nav-tree-test-{tag}-{}-{nanos}", std::process::id()))
            .join("ade-nav-tree.json")
    }

    #[test]
    fn missing_or_legacy_or_corrupt_file_falls_back_to_defaults() {
        let path = temp_prefs_file("legacy");
        let missing = NavTreePrefs::load(&path);
        assert_eq!(missing.bots_collapsed(), DEFAULT_BOTS_COLLAPSED);
        assert_eq!(missing.projects_collapsed(), DEFAULT_PROJECTS_COLLAPSED);
        assert!(missing.initial_collapsed_projects().is_empty());
        assert!(missing.initial_expanded_worktrees().is_empty());
        assert_eq!(missing.bot_collapsed("bot-1"), None);

        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Legacy empty JSON object / unknown fields
        std::fs::write(&path, r#"{"version":0,"unknownFlag":true}"#).unwrap();
        let legacy = NavTreePrefs::load(&path);
        assert_eq!(legacy.bots_collapsed(), DEFAULT_BOTS_COLLAPSED);
        assert_eq!(legacy.projects_collapsed(), DEFAULT_PROJECTS_COLLAPSED);
        assert_eq!(
            legacy
                .project_collapsed(Path::new("/repo/a"))
                .unwrap_or(DEFAULT_PROJECT_COLLAPSED),
            DEFAULT_PROJECT_COLLAPSED
        );
        assert_eq!(
            legacy
                .bot_collapsed("bot-1")
                .unwrap_or(DEFAULT_BOT_COLLAPSED),
            DEFAULT_BOT_COLLAPSED
        );
        assert_eq!(
            legacy
                .worktree_expanded(Path::new("/repo/a/wt"))
                .unwrap_or(DEFAULT_WORKTREE_EXPANDED),
            DEFAULT_WORKTREE_EXPANDED
        );

        // Corrupt JSON falls back cleanly without panicking.
        std::fs::write(&path, "{not-valid-json").unwrap();
        assert_eq!(NavTreePrefs::load(&path), NavTreePrefs::default());

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn round_trip_deduplicates_equivalent_paths_and_preserves_explicit_values() {
        let path = temp_prefs_file("roundtrip");
        let mut prefs = NavTreePrefs::default();
        prefs.set_bots_collapsed(true);
        prefs.set_projects_collapsed(true);
        prefs.set_project_collapsed(Path::new("G:/code/Winc/"), true);
        prefs.set_project_collapsed(Path::new(r"g:\code\winc"), false);
        prefs.set_project_collapsed(Path::new("/Users/dev/app/"), true);
        prefs.set_bot_collapsed("bot-1", false);
        prefs.set_bot_collapsed("bot-2", true);
        prefs.set_worktree_expanded(Path::new(r"G:\code\Winc.worktrees\feat\"), true);
        prefs.set_worktree_expanded(Path::new("G:/code/Winc.worktrees/other"), false);

        prefs.save(&path).unwrap();
        let loaded = NavTreePrefs::load(&path);

        assert!(loaded.bots_collapsed());
        assert!(loaded.projects_collapsed());
        assert_eq!(loaded.project_collapsed.len(), 2);
        assert_eq!(loaded.project_collapsed(Path::new("G:/code/Winc")), Some(false));
        assert_eq!(
            loaded.project_collapsed(Path::new("/Users/dev/app")),
            Some(true)
        );
        assert_eq!(loaded.bot_collapsed("bot-1"), Some(false));
        assert_eq!(loaded.bot_collapsed("bot-2"), Some(true));
        assert_eq!(loaded.bot_collapsed("bot-new"), None);
        assert_eq!(
            loaded.worktree_expanded(Path::new("g:/code/winc.worktrees/feat")),
            Some(true)
        );
        assert_eq!(
            loaded.worktree_expanded(Path::new("G:/code/Winc.worktrees/other")),
            Some(false)
        );
        assert_eq!(
            loaded.worktree_expanded(Path::new("G:/code/Winc.worktrees/new")),
            None
        );

        let collapsed = loaded.initial_collapsed_projects();
        assert_eq!(collapsed.len(), 1);
        assert!(collapsed.iter().any(|p| same_path(p, Path::new("/Users/dev/app"))));
        let expanded = loaded.initial_expanded_worktrees();
        assert_eq!(expanded.len(), 1);
        assert!(
            expanded
                .iter()
                .any(|p| same_path(p, Path::new("G:/code/Winc.worktrees/feat")))
        );

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
