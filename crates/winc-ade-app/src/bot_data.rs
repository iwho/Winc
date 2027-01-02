//! Bot 任务单/派工分组与 Bot Home 文件预览。

use super::*;

pub(crate) fn delivery_path() -> Option<PathBuf> {
    winc_ade_runtime::delivery_path()
}
pub(crate) fn effective_items(items: &[BotItemRecord], ledger: &Ledger) -> Vec<BotItemRecord> {
    let mut rows = items.to_vec();
    for i in &mut rows {
        if i.kind == BotItemKind::Merge && ledger.is_closed(&i.id) {
            i.status = BotItemStatus::Done;
        }
    }
    rows.sort_by_key(|i| std::cmp::Reverse(i.updated_at));
    let mut seen = BTreeSet::new();
    rows.retain(|i| seen.insert(i.id.clone()));
    rows
}

/// Bot Home 文件只读预览最大读取字节数（64 KiB）。
pub const BOT_FILE_PREVIEW_MAX_BYTES: usize = 64 * 1024;

/// Bot 任务单卡片当前展开的内联操作类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotItemInlineAction {
    /// 展开「完成」操作栏（审查结论或确认完成）。
    Complete(String),
    /// 展开「转交」操作栏（选择目标 Bot）。
    Reassign(String),
}

/// 按当前 Bot 过滤分组后的任务单引用集合。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct BotItemGroups<'a> {
    /// 待处理（`status == Open` 且指向当前 Bot，或无当前 Bot 时全部 Open）。
    pub received: Vec<&'a BotItemRecord>,
    /// 已发出（`status == Open` 且由当前 Bot 发起指向他人）。
    pub outgoing: Vec<&'a BotItemRecord>,
    /// 已完成/已取消（`status != Open` 且与当前 Bot 相关，或无当前 Bot 时全部非 Open）。
    pub done: Vec<&'a BotItemRecord>,
}

/// Bot Home 文件清单分组。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotHomeFileGroup {
    /// 核心配置。
    Core,
    /// 专题记忆（`memory/*.md`）。
    Memory,
    /// 私有技能（`skills/<name>/SKILL.md`）。
    Skill,
    /// 其他文件与目录。
    Other,
}

/// Bot Home 目录中的单个可预览文件条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotHomeFileEntry {
    /// 相对顶层的缩进深度。
    pub depth: usize,
    /// 是否为目录。
    pub directory: bool,
    /// 目录是否展开。
    pub expanded: bool,
    /// 系统托管，仅供预览。
    pub managed: bool,
    /// 文件绝对路径。
    pub path: PathBuf,
    /// 展示用文件名或相对标签。
    pub title: String,
    /// 所属分组。
    pub group: BotHomeFileGroup,
}

/// Bot Home 文件只读预览状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotFilePreview {
    /// 文件绝对路径。
    pub path: PathBuf,
    /// 展示标题。
    pub title: String,
    /// 文件文本内容（或友好错误提示）。
    pub content: String,
    /// 内容是否因超出字节上限而被截断。
    pub truncated: bool,
}

/// 将任务单按 `active_bot_id` 划分为 `received` / `outgoing` / `done` 三组。
#[must_use]
pub fn partition_bot_items<'a>(
    items: &'a [BotItemRecord],
    active_bot_id: Option<&str>,
) -> BotItemGroups<'a> {
    let mut groups = BotItemGroups::default();
    for item in items {
        if item.status == BotItemStatus::Open {
            match active_bot_id {
                Some(bot_id) => {
                    if item.to_bot == bot_id {
                        groups.received.push(item);
                    } else if item.from_bot == bot_id {
                        groups.outgoing.push(item);
                    }
                }
                None => groups.received.push(item),
            }
        } else {
            let matches_bot = match active_bot_id {
                Some(bot_id) => item.to_bot == bot_id || item.from_bot == bot_id,
                None => true,
            };
            if matches_bot {
                groups.done.push(item);
            }
        }
    }
    groups
}

/// 统计 `status == BotItemStatus::Open` 时每个 `to_bot` 的待处理任务单数量。
#[must_use]
pub fn count_open_items_by_bot(items: &[BotItemRecord]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for item in items {
        if item.status == BotItemStatus::Open {
            *counts.entry(item.to_bot.clone()).or_insert(0) += 1;
        }
    }
    counts
}

pub(crate) fn pending_counts(items: &[BotItemRecord]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for item in items.iter().filter(|i| {
        i.status == BotItemStatus::Open && matches!(i.kind, BotItemKind::Plan | BotItemKind::Merge)
    }) {
        *counts.entry(item.to_bot.clone()).or_default() += 1;
    }
    counts
}

/// 将右侧 `BotPanel` 的数据严格限制在当前选中的 `active_bot_id` 作用域内。
///
/// 当 `active_bot_id` 为 `None` 时返回全空集合，绝不跨 Bot 混排。
pub(crate) fn scope_bot_panel_data<'a>(
    items: &'a [BotItemRecord],
    dispatches: &'a [DispatchRecord],
    sessions: &'a [ShellAgentSession],
    active_bot_id: Option<&str>,
) -> (
    BotItemGroups<'a>,
    Vec<&'a DispatchRecord>,
    Vec<&'a ShellAgentSession>,
) {
    let Some(id) = active_bot_id else {
        return (BotItemGroups::default(), Vec::new(), Vec::new());
    };
    let item_groups = partition_bot_items(items, Some(id));
    let bot_dispatches = partition_bot_dispatches(dispatches, Some(id));
    let dispatch_ids: BTreeSet<_> = bot_dispatches.iter().map(|d| d.id.as_str()).collect();
    let bot_sessions = sessions
        .iter()
        .filter(|s| {
            s.bot_id.as_deref() == Some(id)
                || (s.bot_id.is_none()
                    && s.dispatch_id
                        .as_deref()
                        .is_some_and(|d| dispatch_ids.contains(d)))
        })
        .collect();
    (item_groups, bot_dispatches, bot_sessions)
}

/// 校验当前 `active_bot_id` 是否仍存在于 `bot_records`；已删除时返回 `None`。
pub(crate) fn validate_active_bot_id<'a>(
    active_bot_id: Option<&'a str>,
    bot_records: &[BotRecord],
) -> Option<&'a str> {
    active_bot_id.filter(|id| bot_records.iter().any(|b| b.id == *id))
}

/// 按 `active_bot_id` 过滤派工记录并按 `updated_at` 降序、`id` 降序排列。
#[must_use]
pub fn partition_bot_dispatches<'a>(
    dispatches: &'a [DispatchRecord],
    active_bot_id: Option<&str>,
) -> Vec<&'a DispatchRecord> {
    let mut out: Vec<&'a DispatchRecord> = dispatches
        .iter()
        .filter(|d| match active_bot_id {
            Some(bot_id) => d.from_bot.as_deref() == Some(bot_id),
            None => true,
        })
        .collect();
    out.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| b.id.cmp(&a.id))
    });
    out
}

/// 收集 Bot Home 顶层条目，子目录按需加载。
#[must_use]
pub fn collect_bot_home_files(paths: &BotHomePaths) -> Vec<BotHomeFileEntry> {
    home_tree::HomeTree::default().list(&paths.home_dir)
}

/// 安全读取 Bot Home 文件内容（上限 `max_bytes`，按 UTF-8 字符边界截断，绝不 panic）。
#[must_use]
pub fn read_bot_file_preview(path: &Path, max_bytes: usize) -> BotFilePreview {
    let title = path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(err) => {
            return BotFilePreview {
                path: path.to_path_buf(),
                title,
                content: t!("ade-bot-file-read-error", err = err.to_string()),
                truncated: false,
            };
        }
    };
    let mut buf = Vec::new();
    let limit = (max_bytes as u64).saturating_add(1);
    if let Err(err) = file.take(limit).read_to_end(&mut buf) {
        return BotFilePreview {
            path: path.to_path_buf(),
            title,
            content: t!("ade-bot-file-read-error", err = err.to_string()),
            truncated: false,
        };
    }
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
    }
    let content = if truncated {
        match String::from_utf8(buf) {
            Ok(s) => s,
            Err(err) => {
                let valid = err.utf8_error().valid_up_to();
                let raw = err.into_bytes();
                String::from_utf8_lossy(&raw[..valid]).into_owned()
            }
        }
    } else {
        String::from_utf8_lossy(&buf).into_owned()
    };
    BotFilePreview {
        path: path.to_path_buf(),
        title,
        content,
        truncated,
    }
}
