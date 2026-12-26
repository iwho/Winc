//! 纯 UI 层的工具调用分类、连续分组与路径缩写（ derived presentation state ）。
//!
//! 严格遵循以下约束：
//! - 不重排原始 `Transcript.cards` 事件顺序；
//! - 不修改原始 `Item` 的文本、输出、路径与 Diff 统计；
//! - 不发起任何额外 LLM 请求，不猜测未知命令是否为测试；
//! - 分组标识仅基于稳定的 `(TurnKey, item.id)`，不使用易变的列表下标。

use std::collections::{HashMap, HashSet};
use std::path::Path;

use winc_agent::{Item, ItemKind, LineChanges, TurnKey};
use winc_i18n::t;

/// 工具调用的 UI 分类（用于连续分组聚合与摘要展示）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ToolCategory {
    Read,
    Search,
    Edit,
    Command,
    Test,
    Planning,
    External,
    Other,
}

impl ToolCategory {
    /// 基于真实 `ItemKind` 与可靠结构化信号进行分类，不做模糊猜测。
    pub(crate) fn classify(item: &Item) -> Self {
        match item.kind {
            ItemKind::Read => Self::Read,
            ItemKind::Search => Self::Search,
            ItemKind::FileChange => Self::Edit,
            ItemKind::Test => Self::Test,
            ItemKind::Command => {
                if is_reliable_test_command(&item.text) {
                    Self::Test
                } else {
                    Self::Command
                }
            }
            ItemKind::Plan => Self::Planning,
            ItemKind::Subagent => Self::External,
            ItemKind::Tool => Self::Other,
            ItemKind::User
            | ItemKind::Message
            | ItemKind::Commentary
            | ItemKind::Compaction
            | ItemKind::Error => Self::Other,
        }
    }

    /// 是否允许被连续聚合成一个 `ExecutionGroup`。
    pub(crate) fn is_groupable(kind: ItemKind) -> bool {
        matches!(
            kind,
            ItemKind::Read
                | ItemKind::Search
                | ItemKind::FileChange
                | ItemKind::Command
                | ItemKind::Test
                | ItemKind::Subagent
                | ItemKind::Tool
        )
    }

    /// 是否属于默认成功即折叠的类别（读取、搜索、文件修改）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn auto_collapses_when_settled(self) -> bool {
        matches!(self, Self::Read | Self::Search | Self::Edit)
    }

    /// 本地化的分组标题名称。
    #[allow(dead_code)]
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Read => t!("agent-exec-read"),
            Self::Search => t!("agent-exec-search"),
            Self::Edit => t!("agent-exec-edit"),
            Self::Command => t!("agent-exec-command"),
            Self::Test => t!("agent-exec-test"),
            Self::Planning => t!("agent-exec-plan"),
            Self::External => t!("agent-exec-external"),
            Self::Other => t!("agent-exec-other"),
        }
    }

    /// 单条紧凑工具行使用的简短动作词。
    pub(crate) fn action_verb(self) -> &'static str {
        match self {
            Self::Read => t!("agent-action-read"),
            Self::Search => t!("agent-action-search"),
            Self::Edit => t!("agent-action-edit"),
            Self::Command => t!("agent-action-run"),
            Self::Test => t!("agent-action-test"),
            Self::Planning => t!("agent-plan"),
            Self::External => t!("agent-action-subagent"),
            Self::Other => t!("agent-action-tool"),
        }
    }
}

/// 仅在命令前缀具有明确、可靠依据时识别为测试或静态检查命令。
/// 未知命令一律归入 `ToolCategory::Command`，不做模糊猜测。
fn is_reliable_test_command(raw: &str) -> bool {
    let cmd = raw.trim();
    if cmd.is_empty() {
        return false;
    }
    let lower = cmd.to_ascii_lowercase();
    let prefixes = [
        "cargo test",
        "cargo check",
        "cargo clippy",
        "pytest",
        "python -m pytest",
        "python3 -m pytest",
        "go test",
        "npm test",
        "npm run test",
        "pnpm test",
        "yarn test",
        "bun test",
        "vitest",
        "jest",
        "cargo fmt --check",
        "cargo fmt --all -- --check",
    ];
    prefixes.iter().any(|prefix| {
        lower.strip_prefix(prefix).is_some_and(|rest| {
            rest.is_empty() || rest.starts_with([' ', '\t', '\n', ';', '&', '|'])
        })
    })
}

/// 稳定的执行分组标识：由所属轮次和组内首条事件的 `item.id` 唯一决定。
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ExecutionGroupKey {
    pub(crate) turn: TurnKey,
    pub(crate) anchor_id: String,
}

#[allow(dead_code)]
impl ExecutionGroupKey {
    pub(crate) fn new(turn: TurnKey, anchor_id: String) -> Self {
        Self { turn, anchor_id }
    }
}

/// 单个工具卡片的实时执行状态归类（用于聚合统计与可见性判定）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolRunState {
    Running,
    Completed,
    Failed,
    Declined,
    Interrupted,
}

impl ToolRunState {
    pub(crate) fn from_item(item: &Item, done: bool) -> Self {
        if item.status == "failed" || item.exit_code.is_some_and(|code| code != 0) {
            Self::Failed
        } else if item.status == "declined" {
            Self::Declined
        } else if matches!(item.status.as_str(), "interrupted" | "cancelled") {
            Self::Interrupted
        } else if item.status == "completed" || (item.status.is_empty() && done) {
            Self::Completed
        } else if item.status == "inProgress" || !done {
            Self::Running
        } else {
            Self::Completed
        }
    }

    #[allow(dead_code)]
    pub(crate) fn is_attention(self) -> bool {
        matches!(self, Self::Running | Self::Failed)
    }
}

/// 挂在 `Card` 上的派生分组元数据（由 `Transcript::layout_execution_groups` 维护）。
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub(crate) struct ExecutionGroupMeta {
    pub(crate) key: ExecutionGroupKey,
    pub(crate) category: ToolCategory,
    /// 该分组总计包含的工具调用条数（仅 `>= 2` 时渲染分组头栏）。
    pub(crate) total: usize,
    pub(crate) running: usize,
    pub(crate) failed: usize,
    /// 是否为本连续分组的首条卡片（用于挂载折叠头栏）。
    pub(crate) is_head: bool,
    /// 该分组当前是否展开。
    pub(crate) expanded: bool,
    /// 该卡片是否因所属分组折叠而被隐藏（运行中、失败与手动展开项永远不会被隐藏）。
    pub(crate) hidden: bool,
    /// 同一分组内经去重缩写后的安全显示路径（仅针对单文件路径工具）。
    pub(crate) short_path: Option<String>,
}

/// 规范化路径分隔符为 `/`，去除 Windows `\\?\` 长路径前缀。
pub(crate) fn normalize_path_slashes(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix(r"\\?\")
        .or_else(|| trimmed.strip_prefix("//?/"))
        .unwrap_or(trimmed);
    stripped.replace('\\', "/")
}

/// 计算相对工作区根目录的路径（若不在工作区下则返回规范化后的原路径）。
/// 在 Windows 盘符路径上支持大小写不敏感前缀匹配。
pub(crate) fn relative_display_path(raw: &str, workspace_root: Option<&Path>) -> String {
    let norm = normalize_path_slashes(raw);
    if norm.is_empty() {
        return String::new();
    }
    let Some(root) = workspace_root else {
        return norm;
    };
    let root_norm = normalize_path_slashes(&root.to_string_lossy());
    let root_clean = root_norm.trim_end_matches('/');
    if root_clean.is_empty() {
        return norm;
    }
    let is_windows_drive = root_clean.len() >= 2 && root_clean.as_bytes()[1] == b':';
    let matched = if is_windows_drive {
        let norm_lower = norm.to_ascii_lowercase();
        let root_lower = root_clean.to_ascii_lowercase();
        norm_lower
            .strip_prefix(&root_lower)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    } else {
        norm.strip_prefix(root_clean)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    if matched {
        let rest = &norm[root_clean.len()..];
        let trimmed = rest.trim_start_matches('/');
        if trimmed.is_empty() {
            norm
        } else {
            trimmed.to_owned()
        }
    } else {
        norm
    }
}

/// 提取工具卡片中可用于路径缩写展示的原始路径（若不是明确的单/多路径列表则返回 `None`）。
pub(crate) fn primary_item_path(item: &Item) -> Option<&str> {
    if item.files.len() == 1 {
        let s = item.files[0].to_str()?;
        return (!s.trim().is_empty()).then_some(s.trim());
    }
    if matches!(item.kind, ItemKind::Read) {
        let first_line = item.text.lines().next()?.trim();
        if !first_line.is_empty()
            && !first_line.contains('\n')
            && (first_line.contains('/') || first_line.contains('\\') || first_line.contains('.'))
        {
            return Some(first_line);
        }
    }
    None
}

/// 对同一分组内的一批路径进行缩写：
/// - 默认仅显示文件名（保留扩展名）；
/// - 同一分组中出现重名文件时，逐级补齐父目录直至能够区分（取最短相对路径）。
pub(crate) fn shorten_paths(raw_paths: &[&str], workspace_root: Option<&Path>) -> Vec<String> {
    let rels: Vec<Vec<String>> = raw_paths
        .iter()
        .map(|raw| {
            relative_display_path(raw, workspace_root)
                .split('/')
                .filter(|seg| !seg.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .collect();
    if rels.is_empty() {
        return Vec::new();
    }
    let mut depths: Vec<usize> = vec![1; rels.len()];
    let max_len = rels.iter().map(Vec::len).max().unwrap_or(1);
    for _ in 0..max_len {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for (segs, &depth) in rels.iter().zip(&depths) {
            let label = tail_join(segs, depth);
            *counts.entry(label).or_default() += 1;
        }
        let mut changed = false;
        for (idx, segs) in rels.iter().enumerate() {
            let label = tail_join(segs, depths[idx]);
            if counts.get(&label).copied().unwrap_or(0) > 1 && depths[idx] < segs.len() {
                depths[idx] += 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    rels.iter()
        .zip(raw_paths)
        .zip(depths)
        .map(|((segs, raw), depth)| {
            if segs.is_empty() {
                raw.trim().to_owned()
            } else {
                tail_join(segs, depth)
            }
        })
        .collect()
}

fn tail_join(segs: &[String], depth: usize) -> String {
    if segs.is_empty() {
        return String::new();
    }
    let take = depth.clamp(1, segs.len());
    segs[segs.len() - take..].join("/")
}

/// 统计单条文件修改卡片的真实增删行数（仅在 `files` 与 `file_stats` 对齐且全部有真实数据时返回）。
pub(crate) fn card_diff_totals(item: &Item) -> Option<LineChanges> {
    if item.kind != ItemKind::FileChange
        || item.files.is_empty()
        || item.files.len() != item.file_stats.len()
    {
        return None;
    }
    item.file_stats
        .iter()
        .try_fold(LineChanges::default(), |acc, stat| {
            let stat = (*stat)?;
            Some(LineChanges {
                added: acc.added.saturating_add(stat.added),
                removed: acc.removed.saturating_add(stat.removed),
            })
        })
}

/// 为文件修改卡片生成简短摘要（如 `plan.rs` 或 `plan.rs 等 3 个文件`）。
pub(crate) fn file_change_summary(item: &Item, workspace_root: Option<&Path>) -> String {
    if !item.files.is_empty() {
        let first_raw = item.files[0].to_string_lossy();
        let shortened = shorten_paths(&[first_raw.as_ref()], workspace_root);
        let first = shortened.into_iter().next().unwrap_or_default();
        if item.files.len() == 1 {
            return first;
        }
        return t!(
            "agent-exec-files-more",
            name = first.as_str(),
            count = item.files.len()
        );
    }
    compact_single_line(&item.text, 120)
}

/// 将多行工具预览文本压缩为单行并截断。
pub(crate) fn compact_single_line(raw: &str, max_bytes: usize) -> String {
    winc_agent::prefix(raw, max_bytes)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// 构建工具调用的紧凑主标题（省略已完成状态的冗余“已结束”，非成功状态保留明确语义）。
pub(crate) fn compact_tool_label(
    item: &Item,
    done: bool,
    short_path: Option<&str>,
    workspace_root: Option<&Path>,
) -> (String, Option<&'static str>) {
    let category = ToolCategory::classify(item);
    let state = ToolRunState::from_item(item, done);
    let status_note = match state {
        ToolRunState::Completed => None,
        ToolRunState::Running => Some(t!("agent-running-tool")),
        ToolRunState::Failed => Some(t!("agent-tool-failed")),
        ToolRunState::Declined => Some(t!("agent-deny")),
        ToolRunState::Interrupted => Some(t!("agent-interrupted")),
    };
    let primary = if let Some(path) = short_path.filter(|s| !s.is_empty()) {
        path.to_owned()
    } else if item.kind == ItemKind::FileChange {
        file_change_summary(item, workspace_root)
    } else {
        compact_single_line(&item.text, 180)
    };
    let verb = category.action_verb();
    let label = if primary.is_empty() {
        verb.to_owned()
    } else {
        format!("{verb}  {primary}")
    };
    (label, status_note)
}

/// 为同一连续组内的所有卡片计算去重后的短路径（保留顺序，缺失路径的位置返回 `None`）。
pub(crate) fn group_short_paths(
    items: &[&Item],
    workspace_root: Option<&Path>,
) -> Vec<Option<String>> {
    let mut raw_indices = Vec::new();
    let mut raw_paths = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        if let Some(p) = primary_item_path(item) {
            raw_indices.push(idx);
            raw_paths.push(p);
        }
    }
    let shortened = shorten_paths(&raw_paths, workspace_root);
    let mut out = vec![None; items.len()];
    for (idx, short) in raw_indices.into_iter().zip(shortened) {
        out[idx] = Some(short);
    }
    out
}

/// 返回指定分组在无用户手动覆写时的默认展开状态。
/// - 全部完成的读取/搜索/修改连续组默认折叠；
/// - 含运行中/失败项的分组保持展开（且非成功项本身在 `hidden` 判定中也永远可见）。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn default_group_expanded(
    category: ToolCategory,
    total: usize,
    running: usize,
    failed: usize,
) -> bool {
    if total < 2 || running > 0 || failed > 0 {
        return true;
    }
    !category.auto_collapses_when_settled()
}

/// 判断是否应为一批工具去重并清理过期的手动展开覆写键（可选维护用）。
#[allow(dead_code)]
pub(crate) fn live_group_keys<'a>(
    metas: impl Iterator<Item = Option<&'a ExecutionGroupMeta>>,
) -> HashSet<ExecutionGroupKey> {
    metas.flatten().map(|meta| meta.key.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn make_item(id: &str, kind: ItemKind, text: &str, status: &str) -> Item {
        Item {
            id: id.to_owned(),
            kind,
            text: text.to_owned(),
            output: String::new(),
            status: status.to_owned(),
            files: Vec::new(),
            file_stats: Vec::new(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
        }
    }

    #[test]
    fn classifies_reliable_test_commands_without_guessing_unknowns() {
        let test_cmd = make_item(
            "1",
            ItemKind::Command,
            "cargo test -p winc-app",
            "completed",
        );
        assert_eq!(ToolCategory::classify(&test_cmd), ToolCategory::Test);

        let clippy = make_item(
            "2",
            ItemKind::Command,
            "cargo clippy --workspace",
            "completed",
        );
        assert_eq!(ToolCategory::classify(&clippy), ToolCategory::Test);

        let build = make_item("3", ItemKind::Command, "cargo build --release", "completed");
        assert_eq!(ToolCategory::classify(&build), ToolCategory::Command);

        let custom = make_item("4", ItemKind::Command, "echo test_mode", "completed");
        assert_eq!(ToolCategory::classify(&custom), ToolCategory::Command);

        let unknown = make_item("5", ItemKind::Tool, "mcp:custom", "completed");
        assert_eq!(ToolCategory::classify(&unknown), ToolCategory::Other);
    }

    #[test]
    fn shortens_and_disambiguates_unix_and_windows_paths() {
        let unix_root = Path::new("/repo");
        assert_eq!(
            shorten_paths(&["/repo/crates/a/plan.rs"], Some(unix_root)),
            vec!["plan.rs"]
        );
        assert_eq!(
            shorten_paths(
                &[
                    "/repo/crates/winc-app/src/app/agent/plan.rs",
                    "/repo/crates/winc-app/src/view/agent/plan.rs",
                ],
                Some(unix_root)
            ),
            vec!["app/agent/plan.rs", "view/agent/plan.rs"]
        );

        let win_root = Path::new(r"G:\code\Winc");
        assert_eq!(
            shorten_paths(
                &[
                    r"g:\code\Winc\crates\winc-app\src\app\mod.rs",
                    r"\\?\G:\code\Winc\crates\winc-ade\src\main.rs",
                ],
                Some(win_root)
            ),
            vec!["mod.rs", "main.rs"]
        );
        assert_eq!(
            shorten_paths(&[r"C:\foo\a\lib.rs", r"C:\foo\b\lib.rs"], None),
            vec!["a/lib.rs", "b/lib.rs"]
        );
    }

    #[test]
    fn diff_totals_require_complete_real_stats() {
        let mut item = make_item("1", ItemKind::FileChange, "patch", "completed");
        item.files = vec![PathBuf::from("a.rs"), PathBuf::from("b.rs")];
        item.file_stats = vec![
            Some(LineChanges {
                added: 10,
                removed: 2,
            }),
            Some(LineChanges {
                added: 5,
                removed: 0,
            }),
        ];
        assert_eq!(
            card_diff_totals(&item),
            Some(LineChanges {
                added: 15,
                removed: 2
            })
        );

        item.file_stats[1] = None;
        assert_eq!(card_diff_totals(&item), None);
    }

    #[test]
    fn default_collapse_keeps_running_and_failed_visible() {
        assert!(!default_group_expanded(ToolCategory::Read, 3, 0, 0));
        assert!(!default_group_expanded(ToolCategory::Search, 2, 0, 0));
        assert!(!default_group_expanded(ToolCategory::Edit, 4, 0, 0));
        assert!(default_group_expanded(ToolCategory::Read, 1, 0, 0));
        assert!(default_group_expanded(ToolCategory::Read, 3, 1, 0));
        assert!(default_group_expanded(ToolCategory::Edit, 3, 0, 1));
        assert!(default_group_expanded(ToolCategory::Command, 2, 0, 0));
    }

    #[test]
    fn compact_tool_label_omits_redundant_finished_text() {
        let done_read = make_item("1", ItemKind::Read, "/repo/src/plan.rs", "completed");
        let (label, status) = compact_tool_label(&done_read, true, Some("plan.rs"), None);
        assert!(label.contains("plan.rs"));
        assert!(status.is_none());

        let failed_cmd = make_item("2", ItemKind::Command, "cargo test", "failed");
        let (_, status) = compact_tool_label(&failed_cmd, true, None, None);
        assert!(status.is_some());
    }
}
