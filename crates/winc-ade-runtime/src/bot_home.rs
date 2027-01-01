//! Pure-Rust Bot Home provisioning and built-in per-Bot memory engine.
//!
//! Each Bot owns an isolated home directory (`<bots_root>/<id>/`) containing:
//!
//! - Managed files (rewritten idempotently when content drifts):
//!   - `bot.json` — metadata (`id`, `name`, `agent`, `avatar`, `color`,
//!     `memoryEnabled`, optional external `workingDir`).
//!   - `AGENTS.md` — identity, file layout, memory & safety conventions for CLI agents.
//!   - `CLAUDE.md` — `@AGENTS.md` import shim for Claude Code.
//!   - `.agents/skills` and `.claude/skills` — Directory Junction / symlink to `skills/`.
//! - User/Bot-owned assets (created only when missing, never overwritten):
//!   - `SOUL.md` — persona, responsibilities, and `## Never` guardrails.
//!   - `MEMORY.md` — newest-first flat fact index (plain Markdown is the single source of truth).
//!   - `memory/` — topic-specific notes (`memory/<topic>.md`).
//!   - `skills/` — Bot-private skills directory.
//!
//! External project folders (`BotRecord::workspace_dir`) are strictly separated
//! from `bot_home`: managed files are never written into a user's Git repository.

use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use winc_config::Json;

// (store helpers accessed via crate::store)
use crate::types::BotRecord;

/// Default maximum memory lines injected into a Bot session context.
pub const DEFAULT_BOT_MEMORY_MAX_ITEMS: usize = 12;
/// Default token budget for injected Bot memory context.
pub const DEFAULT_BOT_MEMORY_MAX_TOKENS: usize = 600;
/// Maximum character length for a single `SOUL.md` injected body.
pub const MAX_BOT_SOUL_CHARS: usize = 8_000;
/// Maximum number of skill entries listed in context.
const MAX_SKILL_LIST: usize = 24;
/// Maximum topic files scanned under `memory/`.
const MAX_TOPIC_FILES: usize = 32;
/// Maximum bytes read from a single Markdown file (`SOUL.md`, `MEMORY.md`, `memory/*.md`).
const MAX_MD_READ_BYTES: u64 = 256 * 1024;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Resolved directory and file paths for one Bot Home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotHomePaths {
    /// Isolated Bot Home root (`<bots_root>/<sanitized_id>`).
    pub home_dir: PathBuf,
    /// Effective working directory for sessions (external `workspace_dir` if set, else `home_dir`).
    pub working_dir: PathBuf,
    /// Managed metadata file (`bot.json`).
    pub bot_json: PathBuf,
    /// Managed universal agent instructions (`AGENTS.md`).
    pub agents_md: PathBuf,
    /// Managed Claude Code shim (`CLAUDE.md`).
    pub claude_md: PathBuf,
    /// User/Bot-owned persona file (`SOUL.md`).
    pub soul_md: PathBuf,
    /// User/Bot-owned memory index (`MEMORY.md`).
    pub memory_md: PathBuf,
    /// Topic memory directory (`memory/`).
    pub memory_dir: PathBuf,
    /// Bot-private skills directory (`skills/`).
    pub skills_dir: PathBuf,
}

impl BotHomePaths {
    /// Computes paths inside `bots_root` for `rec` without touching disk.
    #[must_use]
    pub fn from_record(bots_root: &Path, rec: &BotRecord) -> Self {
        let slug = sanitize_bot_id(&rec.id);
        let home_dir = bots_root.join(slug);
        let working_dir = rec
            .workspace_dir
            .clone()
            .unwrap_or_else(|| home_dir.clone());
        Self {
            bot_json: home_dir.join("bot.json"),
            agents_md: home_dir.join("AGENTS.md"),
            claude_md: home_dir.join("CLAUDE.md"),
            soul_md: home_dir.join("SOUL.md"),
            memory_md: home_dir.join("MEMORY.md"),
            memory_dir: home_dir.join("memory"),
            skills_dir: home_dir.join("skills"),
            home_dir,
            working_dir,
        }
    }
}

/// Result of recalling entries from a Bot's `MEMORY.md` and `memory/*.md`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotMemoryRecall {
    /// Selected plain Markdown lines (newest / highest relevance first).
    pub lines: Vec<String>,
    /// Formatted Markdown body (empty when nothing selected).
    pub formatted: String,
    /// Estimated token count of `formatted`.
    pub token_estimate: usize,
    /// Number of candidate lines dropped because they matched a secret pattern.
    pub blocked_sensitive: usize,
}

/// Outcome of writing a new memory fact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryWriteResult {
    /// Fact was written to disk.
    Added {
        /// Destination Markdown file path (`MEMORY.md` or `memory/<topic>.md`).
        path: PathBuf,
        /// Exact bullet line appended.
        line: String,
    },
    /// Equivalent fact already existed; disk unchanged.
    Duplicate,
}

/// Errors produced by Bot memory operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotMemoryError {
    /// Fact text was blank.
    EmptyFact,
    /// Text matched a high-severity secret pattern (rule name only; secret is never echoed).
    SensitiveBlocked(&'static str),
    /// Invalid topic file name.
    InvalidTopic,
    /// Filesystem I/O failure.
    Io(String),
}

impl std::fmt::Display for BotMemoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyFact => write!(f, "memory fact is empty"),
            Self::SensitiveBlocked(rule) => write!(f, "memory blocked by secret filter ({rule})"),
            Self::InvalidTopic => write!(f, "invalid memory topic name"),
            Self::Io(msg) => write!(f, "memory I/O error: {msg}"),
        }
    }
}

impl std::error::Error for BotMemoryError {}

/// Returns the default root directory for all Bot Homes (`<krabo_state_dir>/bots`).
#[must_use]
pub fn default_bots_root() -> PathBuf {
    crate::store::krabo_state_dir()
        .map(|d| d.join(crate::store::KRABO_BOTS_DIR))
        .unwrap_or_else(|| std::env::temp_dir().join("krabo-bots"))
}

/// Ensures the Bot Home directory structure and default files exist on disk.
///
/// Managed files (`bot.json`, `AGENTS.md`, `CLAUDE.md`) are rewritten only when
/// their content differs. User/Bot-owned files (`SOUL.md`, `MEMORY.md`) are
/// created only if absent so local edits are never clobbered. External
/// `workspace_dir` paths are never written to.
///
/// # Errors
///
/// Returns an `io::Error` if creating directories or writing core files fails.
pub fn ensure_bot_home(bots_root: &Path, rec: &BotRecord) -> io::Result<BotHomePaths> {
    let paths = BotHomePaths::from_record(bots_root, rec);
    fs::create_dir_all(&paths.home_dir)?;
    if !crate::maintenance::safe_dir(&paths.home_dir) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    fs::create_dir_all(&paths.memory_dir)?;
    for name in [
        ".runtime",
        ".runtime/tmp",
        ".runtime/logs",
        ".runtime/dispatch",
    ] {
        let dir = paths.home_dir.join(name);
        if !dir.try_exists()? {
            fs::create_dir(&dir)?
        }
        if !crate::maintenance::safe_dir(&dir) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    fs::create_dir_all(&paths.skills_dir)?;

    if rec.workspace_dir.is_some() {
        let _ = fs::create_dir_all(&paths.working_dir);
    }

    // Managed files (idempotent sync).
    write_if_changed(&paths.bot_json, &render_bot_json(rec))?;
    write_if_changed(&paths.agents_md, &render_agents_md(rec, &paths))?;
    write_if_changed(&paths.claude_md, "@AGENTS.md\n")?;
    let dispatch_skill = paths.skills_dir.join("dispatch").join("SKILL.md");
    write_if_changed(&dispatch_skill, &render_dispatch_skill_md(rec))?;
    let item_skill = paths.skills_dir.join("item").join("SKILL.md");
    write_if_changed(&item_skill, &render_item_skill_md(rec))?;
    let bot_skill = paths.skills_dir.join("bot").join("SKILL.md");
    write_if_changed(&bot_skill, &render_bot_skill_md(rec))?;

    write_if_changed(
        &paths.skills_dir.join("schedule").join("SKILL.md"),
        &render_schedule_skill_md(rec),
    )?;

    // User/Bot-owned files (create-once).
    write_if_missing(&paths.soul_md, &render_default_soul_md(rec))?;
    write_if_missing(&paths.memory_md, &render_default_memory_md())?;

    // Best-effort multi-agent skill links (.agents/skills & .claude/skills -> skills/).
    ensure_skill_link(
        &paths.home_dir.join(".agents").join("skills"),
        &paths.skills_dir,
    );
    ensure_skill_link(
        &paths.home_dir.join(".claude").join("skills"),
        &paths.skills_dir,
    );

    Ok(paths)
}

/// Reads `SOUL.md` from `home_dir`, trimming empty content and bounding size.
#[must_use]
pub fn read_bot_soul(home_dir: &Path) -> Option<String> {
    let text = read_bounded_utf8(&home_dir.join("SOUL.md"))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(truncate_chars(trimmed, MAX_BOT_SOUL_CHARS))
    }
}

/// Lists skill directory/file names directly inside `<home_dir>/skills/`.
#[must_use]
pub fn list_bot_skills(home_dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(home_dir.join("skills")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            (!name.starts_with('.')).then_some(name)
        })
        .collect();
    names.sort();
    names.truncate(MAX_SKILL_LIST);
    names
}

/// Recalls relevant, non-sensitive, token-budgeted lines from `MEMORY.md` and `memory/*.md`.
#[must_use]
pub fn recall_bot_memory(
    home_dir: &Path,
    query: &str,
    max_items: usize,
    max_tokens: usize,
) -> BotMemoryRecall {
    if max_items == 0 || max_tokens == 0 {
        return BotMemoryRecall::default();
    }

    let mut candidates: Vec<MemoryCandidate> = Vec::new();
    let mut blocked_sensitive = 0usize;
    let mut seen = HashSet::new();

    if let Some(body) = read_bounded_utf8(&home_dir.join("MEMORY.md")) {
        for (idx, raw_line) in body.lines().enumerate() {
            if let Some(text) = parse_memory_bullet(raw_line) {
                if check_text_sensitive(&text).is_err() {
                    blocked_sensitive += 1;
                    continue;
                }
                let norm = normalize_fact(&text);
                if norm.is_empty() || !seen.insert(norm) {
                    continue;
                }
                candidates.push(MemoryCandidate {
                    text,
                    source: None,
                    order: idx,
                });
            }
        }
    }

    let mut topic_files: Vec<PathBuf> = fs::read_dir(home_dir.join("memory"))
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("md"))
        .collect();
    topic_files.sort();
    topic_files.truncate(MAX_TOPIC_FILES);

    for path in topic_files {
        let Some(topic) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(body) = read_bounded_utf8(&path) else {
            continue;
        };
        for (idx, raw_line) in body.lines().enumerate() {
            if let Some(text) = parse_memory_bullet(raw_line) {
                if check_text_sensitive(&text).is_err() {
                    blocked_sensitive += 1;
                    continue;
                }
                let norm = normalize_fact(&text);
                if norm.is_empty() || !seen.insert(norm) {
                    continue;
                }
                candidates.push(MemoryCandidate {
                    text,
                    source: Some(topic.to_owned()),
                    order: 10_000 + idx,
                });
            }
        }
    }

    if candidates.is_empty() {
        return BotMemoryRecall {
            blocked_sensitive,
            ..BotMemoryRecall::default()
        };
    }

    let tokens = tokenize_query(query);
    if !tokens.is_empty() {
        candidates.sort_by(|a, b| {
            let sa = score_candidate(a, &tokens);
            let sb = score_candidate(b, &tokens);
            sb.cmp(&sa).then_with(|| a.order.cmp(&b.order))
        });
    }

    let mut selected = Vec::new();
    let mut used_tokens = 0usize;
    for cand in candidates {
        if selected.len() >= max_items {
            break;
        }
        let line = match cand.source {
            Some(ref topic) => format!("- [{topic}] {}", cand.text),
            None => format!("- {}", cand.text),
        };
        let cost = estimate_tokens(&line) + 1;
        if !selected.is_empty() && used_tokens + cost > max_tokens {
            continue;
        }
        if selected.is_empty() && cost > max_tokens {
            let clipped = truncate_to_tokens(&line, max_tokens);
            if !clipped.is_empty() {
                selected.push(clipped);
            }
            break;
        }
        used_tokens += cost;
        selected.push(line);
    }

    let formatted = selected.join("\n");
    let token_estimate = if formatted.is_empty() {
        0
    } else {
        estimate_tokens(&formatted)
    };
    BotMemoryRecall {
        lines: selected,
        formatted,
        token_estimate,
        blocked_sensitive,
    }
}

/// Appends a fact to `MEMORY.md` (newest first) or `memory/<topic>.md`, rejecting secrets.
///
/// # Errors
///
/// Returns [`BotMemoryError`] if the fact is empty, contains a secret pattern,
/// uses an invalid topic name, or fails to write.
pub fn append_bot_memory(
    home_dir: &Path,
    fact: &str,
    topic: Option<&str>,
) -> Result<MemoryWriteResult, BotMemoryError> {
    let trimmed = fact.trim().replace('\n', " ");
    let trimmed = trimmed.trim().to_owned();
    if trimmed.is_empty() {
        return Err(BotMemoryError::EmptyFact);
    }
    if let Err(rule) = check_text_sensitive(&trimmed) {
        return Err(BotMemoryError::SensitiveBlocked(rule));
    }

    let target_path = match topic {
        Some(raw) => {
            let clean = sanitize_topic_name(raw).ok_or(BotMemoryError::InvalidTopic)?;
            let dir = home_dir.join("memory");
            fs::create_dir_all(&dir).map_err(|e| BotMemoryError::Io(e.to_string()))?;
            dir.join(format!("{clean}.md"))
        }
        None => home_dir.join("MEMORY.md"),
    };

    let existing = read_bounded_utf8(&target_path).unwrap_or_else(|| match topic {
        Some(raw) => format!("# {}\n\n", raw.trim()),
        None => render_default_memory_md(),
    });

    let norm_new = normalize_fact(&trimmed);
    for line in existing.lines() {
        if let Some(body) = parse_memory_bullet(line)
            && normalize_fact(&strip_leading_date(&body)) == norm_new
        {
            return Ok(MemoryWriteResult::Duplicate);
        }
    }

    let entry = format!("- {} {}", today_utc_date(), trimmed);
    let updated = insert_newest_bullet(&existing, &entry);
    atomic_write(&target_path, &updated).map_err(|e| BotMemoryError::Io(e.to_string()))?;
    Ok(MemoryWriteResult::Added {
        path: target_path,
        line: entry,
    })
}

/// Removes lines in `MEMORY.md` containing `needle` (case-insensitive).
///
/// Plain Markdown is the single source of truth — removed lines stay gone.
///
/// # Errors
///
/// Returns [`BotMemoryError`] if `needle` is empty or I/O fails.
pub fn forget_bot_memory(home_dir: &Path, needle: &str) -> Result<usize, BotMemoryError> {
    let target = needle.trim().to_lowercase();
    if target.is_empty() {
        return Err(BotMemoryError::EmptyFact);
    }
    let path = home_dir.join("MEMORY.md");
    let Some(existing) = read_bounded_utf8(&path) else {
        return Ok(0);
    };
    let mut removed = 0usize;
    let mut kept = Vec::new();
    for line in existing.lines() {
        if parse_memory_bullet(line).is_some() && line.to_lowercase().contains(&target) {
            removed += 1;
        } else {
            kept.push(line);
        }
    }
    if removed > 0 {
        let mut out = kept.join("\n");
        out.push('\n');
        atomic_write(&path, &out).map_err(|e| BotMemoryError::Io(e.to_string()))?;
    }
    Ok(removed)
}

/// Builds the leading session context block for a Bot's first turn.
///
/// Combines:
/// 1. `SOUL.md` (falling back to `fallback_system_prompt` if absent/empty).
/// 2. Budgeted recall from `MEMORY.md` + `memory/*.md` when `memory_enabled` is `true`.
/// 3. Concise list of Bot-private `skills/` if any exist.
/// 4. Explicit Bot Home path note when working inside an external repository.
///
/// 最多注入到 Bot 首轮上下文的项目数。
const MAX_CONTEXT_PROJECTS: usize = 16;
/// 每个项目最多注入的 worktree 数。
const MAX_CONTEXT_WORKTREES_PER_PROJECT: usize = 16;
/// 工作区上下文块整体 token 上限。
const MAX_WORKSPACE_CONTEXT_TOKENS: usize = 500;

/// 将当前运行时快照中的已登记项目与工作树格式化为紧凑的只读上下文块（上限 500 tokens）。
#[must_use]
pub fn format_workspace_context(snapshot: &crate::types::RuntimeSnapshot) -> Option<String> {
    if snapshot.projects.is_empty() {
        return None;
    }
    let selected_project = snapshot.ui.selected_project.as_deref();
    let selected_worktree = snapshot.ui.selected_worktree.as_deref();
    let mut lines = Vec::new();
    lines.push(
        "以下是当前 Krabo 已登记的项目与工作树（供 `dispatch` 查询与派工参考）：".to_owned(),
    );

    let shown_projects = snapshot.projects.len().min(MAX_CONTEXT_PROJECTS);
    for proj in snapshot.projects.iter().take(shown_projects) {
        let proj_mark = if selected_project.is_some_and(|p| p == proj.root.as_path()) {
            " [current]"
        } else {
            ""
        };
        let backend_mark = proj
            .backend
            .map(|b| format!(" [default: {}]", b.key()))
            .unwrap_or_default();
        lines.push(format!(
            "- **{}** (`{}`){proj_mark}{backend_mark}",
            proj.name,
            proj.root.display()
        ));

        if let Some(wts) = snapshot.worktrees.get(&proj.root).filter(|v| !v.is_empty()) {
            for wt in wts.iter().take(MAX_CONTEXT_WORKTREES_PER_PROJECT) {
                let mut tags = Vec::new();
                if wt.path == proj.root {
                    tags.push("main");
                }
                if selected_worktree.is_some_and(|p| p == wt.path.as_path()) {
                    tags.push("current");
                }
                let branch = wt.branch.as_deref().unwrap_or("detached");
                let tag_str = if tags.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", tags.join(", "))
                };
                lines.push(format!("  - `{}` ({branch}){tag_str}", wt.path.display()));
            }
            if wts.len() > MAX_CONTEXT_WORKTREES_PER_PROJECT {
                lines.push(format!(
                    "  - ...（其余 {} 个工作树省略，可运行 `krabo workspaces` 查看）",
                    wts.len() - MAX_CONTEXT_WORKTREES_PER_PROJECT
                ));
            }
        } else if let Some(vis) = snapshot
            .visible_worktrees
            .get(&proj.root)
            .filter(|v| !v.is_empty())
        {
            for path in vis.iter().take(MAX_CONTEXT_WORKTREES_PER_PROJECT) {
                let mut tags = Vec::new();
                if path == &proj.root {
                    tags.push("main");
                }
                if selected_worktree.is_some_and(|p| p == path.as_path()) {
                    tags.push("current");
                }
                let tag_str = if tags.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", tags.join(", "))
                };
                lines.push(format!("  - `{}`{tag_str}", path.display()));
            }
        } else {
            let tag_str = if selected_worktree.is_some_and(|p| p == proj.root.as_path()) {
                " [main, current]"
            } else {
                " [main]"
            };
            lines.push(format!("  - `{}`{tag_str}", proj.root.display()));
        }
    }
    if snapshot.projects.len() > shown_projects {
        lines.push(format!(
            "- ...（其余 {} 个项目省略，可运行 `krabo workspaces` 查看）",
            snapshot.projects.len() - shown_projects
        ));
    }
    let body = lines.join("\n");
    Some(truncate_to_tokens(&body, MAX_WORKSPACE_CONTEXT_TOKENS))
}

/// 将指定 Bot 当前待处理（`open`）的 Bot Item 任务单格式化为只读摘要；无待办时返回 `None`。
#[must_use]
pub fn format_open_items_context(
    snapshot: &crate::types::RuntimeSnapshot,
    bot_id: &str,
) -> Option<String> {
    let open: Vec<&crate::types::BotItemRecord> = snapshot
        .items
        .iter()
        .filter(|it| it.status == crate::types::BotItemStatus::Open && it.to_bot == bot_id)
        .collect();
    if open.is_empty() {
        return None;
    }
    let mut lines = Vec::with_capacity(open.len() + 1);
    lines.push(format!(
        "以下是当前指派给 `{bot_id}` 的待处理任务单（open items）："
    ));
    for it in open {
        let mut meta = Vec::new();
        if let Some(br) = &it.branch {
            meta.push(format!("branch: {br}"));
        }
        if let Some(wt) = &it.worktree {
            meta.push(format!("worktree: {}", wt.display()));
        }
        let meta_suffix = if meta.is_empty() {
            String::new()
        } else {
            format!(" ({})", meta.join(", "))
        };
        lines.push(format!(
            "- `{}` v{} [{}] from `{}`: {}{}",
            it.id,
            it.version,
            it.kind.as_key(),
            it.from_bot,
            it.title,
            meta_suffix
        ));
    }
    Some(lines.join("\n"))
}

/// 构建 Bot 首轮会话上下文（不包含工作区快照）。
#[must_use]
pub fn build_bot_context(
    paths: &BotHomePaths,
    fallback_system_prompt: &str,
    query: Option<&str>,
    memory_enabled: bool,
) -> Option<String> {
    build_bot_context_with_workspaces(paths, fallback_system_prompt, query, memory_enabled, None)
}

/// 与 [`build_bot_context`] 相同，但在提供 `snapshot` 时额外注入只读 `## Workspaces` 章节。
#[must_use]
pub fn build_bot_context_with_workspaces(
    paths: &BotHomePaths,
    fallback_system_prompt: &str,
    query: Option<&str>,
    memory_enabled: bool,
    snapshot: Option<&crate::types::RuntimeSnapshot>,
) -> Option<String> {
    let mut sections: Vec<String> = Vec::new();

    let soul = read_bot_soul(&paths.home_dir).or_else(|| {
        let trimmed = fallback_system_prompt.trim();
        (!trimmed.is_empty()).then(|| truncate_chars(trimmed, MAX_BOT_SOUL_CHARS))
    });
    if let Some(soul) = soul {
        sections.push(soul);
    }

    if paths.working_dir != paths.home_dir {
        sections.push(format!(
            "## Bot Home\n\n你的独立控制目录是 `{}`；当前工作目录是外部路径 `{}`。\n请勿将 Bot 托管文件（`AGENTS.md`、`CLAUDE.md`、`bot.json`）写入外部代码仓库。",
            paths.home_dir.display(),
            paths.working_dir.display()
        ));
    }

    if memory_enabled {
        let recall = recall_bot_memory(
            &paths.home_dir,
            query.unwrap_or(""),
            DEFAULT_BOT_MEMORY_MAX_ITEMS,
            DEFAULT_BOT_MEMORY_MAX_TOKENS,
        );
        if !recall.formatted.is_empty() {
            sections.push(format!("## Memory\n\n{}", recall.formatted));
        }
    }

    let skills = list_bot_skills(&paths.home_dir);
    if !skills.is_empty() {
        sections.push(format!(
            "## Skills\n\n可用私有技能（位于 `{}`）：{}",
            paths.skills_dir.display(),
            skills.join(", ")
        ));
    }

    if let Some(ws) = snapshot.and_then(format_workspace_context) {
        sections.push(format!("## Workspaces\n\n{ws}"));
    }

    if let (Some(snap), Some(bot_id)) = (
        snapshot,
        paths.home_dir.file_name().and_then(|n| n.to_str()),
    ) && let Some(items) = format_open_items_context(snap, bot_id)
    {
        sections.push(format!("## Open Items\n\n{items}"));
    }

    if sections.is_empty() {
        None
    } else {
        Some(sections.join("\n\n"))
    }
}

/// Estimates token count conservatively (1 token per ~4 ASCII chars, ~1.5 per non-ASCII char).
#[must_use]
pub fn estimate_tokens(text: &str) -> usize {
    let mut ascii = 0usize;
    let mut non_ascii = 0usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            non_ascii += 1;
        }
    }
    ascii.div_ceil(4) + (non_ascii * 3).div_ceil(2)
}

/// Truncates `text` to at most `max_chars` Unicode scalar values.
#[must_use]
pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((idx, _)) => text[..idx].to_owned(),
        None => text.to_owned(),
    }
}

/// Truncates `text` on character boundaries to stay within `max_tokens`.
#[must_use]
pub fn truncate_to_tokens(text: &str, max_tokens: usize) -> String {
    if max_tokens == 0 {
        return String::new();
    }
    let mut used = 0usize;
    let mut ascii = 0usize;
    let mut non_ascii = 0usize;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            non_ascii += 1;
        }
        let next = ascii.div_ceil(4) + (non_ascii * 3).div_ceil(2);
        if next > max_tokens {
            break;
        }
        used = next;
        end = idx + ch.len_utf8();
    }
    let _ = used;
    text[..end].to_owned()
}

/// Fail-closed secret scanner preventing obvious credentials from entering Bot memory.
///
/// Never echoes matched secret values.
///
/// # Errors
///
/// Returns the matched rule name when a high-severity secret pattern is found.
pub fn check_text_sensitive(text: &str) -> Result<(), &'static str> {
    if text.contains("PRIVATE KEY-----") {
        return Err("private_key");
    }
    if has_prefixed_token(text, "sk-", 20) {
        return Err("openai_key");
    }
    if has_prefixed_token(text, "jv_live_", 12) || has_prefixed_token(text, "jv_test_", 12) {
        return Err("typesafe_jev_key");
    }
    for prefix in ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"] {
        if has_prefixed_token(text, prefix, 20) {
            return Err("github_token");
        }
    }
    if has_aws_access_key(text) {
        return Err("aws_access_key");
    }
    for prefix in ["xoxb-", "xoxa-", "xoxp-", "xoxr-", "xoxs-"] {
        if has_prefixed_token(text, prefix, 10) {
            return Err("slack_token");
        }
    }
    if has_prefixed_token(text, "AIza", 35) {
        return Err("google_api_key");
    }
    if has_jwt_token(text) {
        return Err("jwt_token");
    }
    if has_bearer_header(text) {
        return Err("bearer_header");
    }
    if has_secret_assignment(text) {
        return Err("secret_assignment");
    }
    Ok(())
}

/// Resolves a configured nonempty Bot root, falling back to the state directory.
#[must_use]
pub fn resolve_bots_root(configured: Option<&Path>) -> PathBuf {
    configured
        .filter(|path| !path.as_os_str().is_empty())
        .map_or_else(default_bots_root, Path::to_path_buf)
}

/// Parses shared metadata; local-only fields start empty (creation time is zero).
#[must_use]
pub fn parse_bot_json(raw: &str) -> Option<BotRecord> {
    let json = Json::parse(raw)?;
    let id = json.get("id")?.as_str()?;
    let name = json.get("name")?.as_str()?;
    if id.trim().is_empty() || name.trim().is_empty() {
        return None;
    }
    let agent = json.get("agent")?.as_str()?;
    let backend = winc_agent::Backend::ALL
        .into_iter()
        .find(|b| b.key() == agent)?;
    Some(BotRecord {
        id: id.to_owned(),
        name: name.to_owned(),
        backend,
        avatar: json.get("avatar").and_then(Json::as_str).map(str::to_owned),
        color: json
            .get("color")
            .and_then(Json::as_number)
            .filter(|n| n.is_finite() && *n >= 0.0 && *n <= 255.0 && n.fract() == 0.0)
            .map(|n| n as u8),
        workspace_dir: json
            .get("workingDir")
            .and_then(Json::as_str)
            .map(PathBuf::from),
        memory_enabled: json
            .get("memoryEnabled")
            .and_then(Json::as_bool)
            .unwrap_or(true),
        system_prompt: String::new(),
        sessions: Vec::new(),
        created_at: 0,
    })
}

/// Discovers bounded, valid metadata files in direct child directories, sorted by ID.
#[must_use]
pub fn discover_bots_in_root(bots_root: &Path) -> Vec<BotRecord> {
    let Ok(entries) = fs::read_dir(bots_root) else {
        return Vec::new();
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    let mut bots: Vec<_> = entries
        .into_iter()
        .filter_map(|entry| {
            if !entry.file_type().ok()?.is_dir() {
                return None;
            }
            parse_bot_json(&read_bounded_utf8(&entry.path().join("bot.json"))?)
        })
        .collect();
    bots.sort_by(|a, b| a.id.cmp(&b.id));
    bots
}

/// Merges shared fields while retaining local state, workspace paths and local-only Bots.
#[must_use]
pub fn merge_discovered_bots(existing: &[BotRecord], discovered: &[BotRecord]) -> Vec<BotRecord> {
    let mut merged = existing.to_vec();
    for bot in discovered {
        if let Some(local) = merged.iter_mut().find(|local| local.id == bot.id) {
            local.name.clone_from(&bot.name);
            local.backend = bot.backend;
            local.avatar.clone_from(&bot.avatar);
            local.color = bot.color;
            local.memory_enabled = bot.memory_enabled;
        } else {
            let mut bot = bot.clone();
            if bot.workspace_dir.as_ref().is_some_and(|dir| !dir.is_dir()) {
                bot.workspace_dir = None;
            }
            merged.push(bot);
        }
    }
    merged
}

pub(crate) fn merge_bots_root_gitignore(existing: &str) -> String {
    let mut text = existing.to_owned();
    let mut rules = [
        "**/AGENTS.md",
        "**/CLAUDE.md",
        "**/.agents/",
        "**/.claude/",
        "/*/.runtime/",
    ]
    .map(String::from)
    .to_vec();
    for name in crate::maintenance::HOME_LOGS {
        rules.push(format!("/*/{name}"));
        rules.push(format!("!/*/{name}/"));
    }
    rules.push("/*/schedules.json".to_owned());
    rules.push("!/*/schedules.json/".to_owned());
    let uuid = [8, 4, 4, 4, 12].map(|n| "[0-9a-fA-F]".repeat(n)).join("-");
    for ext in ["out", "err"] {
        for prefix in ["inspect", "wake[0-9]*"] {
            let pattern = format!("/*/{prefix}-{uuid}.{ext}");
            rules.push(pattern.clone());
            rules.push(format!("!{pattern}/"));
        }
        // Git's * also accepts non-digits. Exclude those before the fixed UUID suffix.
        rules.push(format!("!/*/wake[0-9]*[^0-9]*-{uuid}.{ext}"));
    }
    for rule in rules {
        if !text.lines().any(|l| l == rule) {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n')
            }
            text.push_str(&rule);
            text.push('\n')
        }
    }
    text
}

/// Creates the default ignore template without replacing an existing file.
///
/// # Errors
/// Returns filesystem errors encountered while creating the root or file.
pub fn ensure_bots_root_gitignore(bots_root: &Path) -> io::Result<()> {
    let path = bots_root.join(".gitignore");
    if path.is_symlink() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let old = if path.try_exists()? {
        fs::read_to_string(&path)?
    } else {
        String::new()
    };
    let text = merge_bots_root_gitignore(&old);
    if old.len() != text.len() {
        atomic_write(&path, &text)?
    }
    Ok(())
}

fn render_bot_json(rec: &BotRecord) -> String {
    let mut fields = std::collections::BTreeMap::new();
    fields.insert("id".to_owned(), Json::String(rec.id.clone()));
    fields.insert("name".to_owned(), Json::String(rec.name.clone()));
    fields.insert(
        "agent".to_owned(),
        Json::String(rec.backend.key().to_owned()),
    );
    fields.insert("memoryEnabled".to_owned(), Json::Bool(rec.memory_enabled));
    if let Some(avatar) = &rec.avatar {
        fields.insert("avatar".to_owned(), Json::String(avatar.clone()));
    }
    if let Some(color) = rec.color {
        fields.insert("color".to_owned(), Json::Number(f64::from(color)));
    }
    if let Some(dir) = &rec.workspace_dir {
        fields.insert(
            "workingDir".to_owned(),
            Json::String(dir.display().to_string()),
        );
    }
    let mut text = Json::Object(fields).write(0);
    text.push('\n');
    text
}

fn render_bot_skill_md(rec: &BotRecord) -> String {
    let exe = std::env::current_exe()
        .ok()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "krabo".to_owned());
    let bot_id = &rec.id;
    format!(
        "---\n\
         name: bot\n\
         description: List, inspect, create, and update Krabo Bots via authenticated local IPC.\n\
         ---\n\n\
         # Bot Management\n\n\
         Use this skill to list, inspect, create, or update Bots in Krabo through the local authenticated IPC.\n\n\
         Current Bot ID: `{bot_id}`\n\n\
         ## Commands\n\n\
         - List all bots:\n\
           `\"{exe}\" bot list`\n\
         - Inspect one bot:\n\
           `\"{exe}\" bot get <id>`\n\
         - Create a bot:\n\
           `\"{exe}\" bot create --name <name> [--backend <codex|claude|agy>] [--workspace <dir>] [--prompt <text> | --prompt-file <path>] [--avatar <key>] [--color <0-255>] [--memory <true|false>]`\n\
         - Update a bot (preserves untouched fields, sessions, and createdAt):\n\
           `\"{exe}\" bot update <id> [--name <name>] [--backend <codex|claude|agy>] [--workspace <dir> | --clear-workspace] [--prompt <text> | --prompt-file <path> | --clear-prompt] [--avatar <key> | --clear-avatar] [--color <0-255> | --clear-color] [--memory <true|false>]`\n\
         - Show CLI help JSON:\n\
           `\"{exe}\" bot --help`\n\n\
         ## Rules\n\n\
         - stdout is JSON; non-zero exit indicates failure with details on stderr.\n\
         - Never pass `..` path traversal in `--workspace` or bot IDs.\n\
         - `--prompt-file` must be UTF-8 (leading BOM is stripped automatically).\n\
         - Deletion is not supported via CLI.\n"
    )
}

fn render_agents_md(rec: &BotRecord, paths: &BotHomePaths) -> String {
    let memory_note = if rec.memory_enabled {
        "- `MEMORY.md` 是你的长期记忆索引（每行一条事实，最新在前），长篇笔记放在 `memory/<topic>.md`。\n\
         - 维护记忆时请附上日期（如 `2026-12-26`），绝不写入密钥、令牌或密码。以磁盘 Markdown 为唯一真相，删除或修改直接生效。"
    } else {
        "- 当前 Bot 已关闭自动记忆注入；除非主人明确要求，否则不要写入 `MEMORY.md`。"
    };
    let external_note = if paths.working_dir != paths.home_dir {
        format!(
            "\n- 你的独立控制目录是 `{}`，外部工作目录是 `{}`；请勿把 Bot 托管文件写入外部仓库。",
            paths.home_dir.display(),
            paths.working_dir.display()
        )
    } else {
        String::new()
    };
    format!(
        "# {name}\n\n\
         你是 {name}，运行在 Krabo 中的常驻 Bot。此目录是你的独立控制目录（Bot Home）。\n\n\
         - `SOUL.md` 定义你的角色、工作方式与行为边界；主人调整你的职责时可同步更新它。\n\
         临时输出放 .runtime/tmp，日志放 .runtime/logs/home.log，派工输出放 .runtime/dispatch/<派工ID>.out 或 .err。证据另存，勿放入临时目录。\n         {memory_note}\n\
         - `skills/` 存放你的私有技能，`.agents/skills` 与 `.claude/skills` 均链接到此目录。{external_note}\n\n\
         Krabo 会自动维护此文件、`CLAUDE.md` 与 `bot.json`；对这三个文件的手动修改会被覆盖。\n",
        name = rec.name
    )
}

fn render_dispatch_skill_md(rec: &BotRecord) -> String {
    format!(
        "---\n\
         name: dispatch\n\
         description: Dispatch an isolated git worktree worker session in Krabo via local IPC.\n\
         ---\n\n\
         # Dispatch Workspace Worker\n\n\
         ## 1. 查询当前已登记项目与工作树\n\n\
         ```text\n\
         krabo workspaces [--refresh] [--discovery <path>]\n\
         winc-aded workspaces [--refresh] [--discovery <path>]\n\
         ```\n\n\
         返回包含 `selectedProject`、`selectedWorktree` 与 `projects[].{{name, root, worktrees[{{path, branch, isMain, visible}}]}}` 的 JSON。\n\n\
         ## 2. 派发隔离 Worktree Worker\n\n\
         当你需要并行修改代码或把重任务交给隔离分支执行时，不要直接改动主分支，\n\
         而是通过已鉴权的 `krabo`（兼容旧入口 `winc-ade` / `winc-aded`）IPC 派发隔离 Worktree Worker：\n\n\
         ```text\n\
         krabo dispatch --repo <repo-path> --branch <branch> [--base <base-ref>] [--worktree <existing-path>] [--model <id>] [--effort <level>] [--permissions <ask|auto|full|skip>] --from-bot {bot_id} (--brief \"<自包含任务说明与验收标准>\" | --brief-file <utf8-path>)\n\
         ```\n\n\
         说明：\n\
         - 任务 brief 必须自包含（目标、边界、验证命令），Worker 不会继承你的聊天记录。\n\
         - 多行或包含中文的任务说明推荐使用 `--brief-file <utf8-path>`（与 `--brief` 互斥），避免 PowerShell 转义与编码乱码。\n\
         - 新建工作树时推荐显式传入 `--base main`（或对应目标分支），避免误从主仓当前 `HEAD` 切分支；未传时默认基于主仓 `HEAD`。\n\
         - 传入 `--worktree <existing-path>` 可直接复用已有工作树；省略时按仓库与分支创建新工作树。\n\
         - 派工强制使用默认配置的客户端（目标工作区默认客户端优先，未设置时使用来源 Bot 的默认客户端），禁止自行通过 `--agent` 或 `--fallback` 切换客户端；只有用户手动新建会话时才允许切换。\n\
         - 派发前会检查已知额度窗口；若默认客户端额度已耗尽，将直接拒绝入队并返回非 0 退出码与结构化错误 JSON：`{{\"error\":\"quota_exceeded\",\"backend\":\"...\",\"retryAt\":\"...\"}}`。\n\
         - 可选 `--model <id>`、`--effort <level>` 与 `--permissions <ask|auto|full|skip>` 用于覆盖 Worker 会话的默认模型、推理强度与权限模式（`skip` 对应免审批跳过权限）。\n\
         - Worker 完成或失败后会先写入 Krabo `Inbox`（即使本会话已关闭也不丢结果）。\n\
         - 执行前需确保 `krabo`（默认已在单进程内自动启动回环 IPC）或独立 `winc-aded` 正在运行（发现文件位于默认 `krabo-ipc.json`，兼容旧版 `winc-aded.json`）。\n\n\
         ## 3. 查询派工状态（只读）\n\n\
         ```text\n\
         krabo dispatch status [dispatch-id] [--discovery <path>]\n\
         ```\n\n\
         仅读取当前 `RuntimeSnapshot.dispatches` 并输出简洁 JSON（指定 `id` 输出单条对象，省略则输出 `{{\"dispatches\":[...]}}`）。\n\n\
         ## 4. 取消或重试派工\n\n\
         ```text\n\
         krabo dispatch cancel <dispatch-id> [--discovery <path>]\n\
         krabo dispatch retry <dispatch-id> [--model <m>] [--effort <e>] [--permissions <p>] [--discovery <path>]\n\
         ```\n\n\
         - `cancel` 仅允许取消 `queued` / `running` 状态的派工，将其标记为 `failed`（`summary: \"cancelled by cli\"`, `errorCode: \"cancelled\"`），若关联会话存在活跃 Turn 会一并发送中断。\n\
         - `retry` 仅允许重试 `failed` 状态的派工，复用原工作树、分支与 brief，强制使用当前默认客户端（禁止切换为非默认后端），并支持覆盖模型/推理强度/权限模式（同样经过额度预检）。\n",
        bot_id = rec.id
    )
}

fn render_schedule_skill_md(rec: &BotRecord) -> String {
    format!(
        r#"---
name: schedule
description: 创建和管理 Bot 的本机定时计划。
---

# 定时计划

使用 Bot 目录中的本机 `schedules.json` 定时计划配置，不随 Git 跨设备同步，无需 GUI 或 daemon 在线。

```text
krabo schedule list --bot {bot_id}
krabo schedule add --bot {bot_id} --title "<标题>" --expr "@every 30m" --prompt "<执行指令>" [--id <id>] [--missed <skip|run_once>] [--disabled]
krabo schedule toggle --bot {bot_id} --id <sched-id>
krabo schedule remove --bot {bot_id} --id <sched-id>
```

所有命令可追加 `--bots-root <path>`；省略时读取 Krabo 配置的 Bot 根目录。
表达式支持 UTC 五字段 cron 和 `@every` 间隔。多行或中文指令可用
`--prompt-file <utf8-path>` 替代 `--prompt`，二者互斥，文件支持 UTF-8 BOM。
`toggle` 翻转启用状态；`remove` 删除计划。运行态由本机调度器单独维护。
"#,
        bot_id = rec.id
    )
}

fn render_item_skill_md(rec: &BotRecord) -> String {
    format!(
        "---\n\
         name: item\n\
         description: Manage Bot Item handoff tasks (list, add, reassign, done) in Krabo via local IPC.\n\
         ---\n\n\
         # Bot Items\n\n\
         使用 `krabo item` 管理 Bot 之间的异步任务单与审阅回执（支持 `list`、`add`、`reassign`、`done`）。\n\n\
         ## 1. 查询任务单\n\n\
         ```text\n\
         krabo item list [--to <bot-id>] [--from <bot-id>] [--status <open|done>] [--discovery <path>]\n\
         ```\n\n\
         ## 2. 新建任务单\n\n\
         ```text\n\
         krabo item add --from {bot_id} --to <bot-id> --kind <task|review|plan> --title \"<标题>\" [--worktree <path>] [--branch <branch>] [--note \"<说明>\" | --note-file <utf8-path>]\n\
         ```\n\n\
         ## 3. 转派任务单\n\n\
         ```text\n\
         krabo item reassign <id> --to <bot-id> --expected-version <v> [--note \"<说明>\" | --note-file <utf8-path>]\n\
         ```\n\n\
         架构师用 plan 提交方案，确认后查收实施 task。派工指定 --from-bot 和 --base main（或对应目标分支）。派工完成后，发起架构师核对 worktree、branch、完整提交与测试。低风险同一 Bot 给自己建 task 自审，中高风险或范围超限则给不同的独立审查 Bot 建 review。均须指定派工 worktree 与 branch，审查通过用 done --verdict pass，备注文件写 JSON，sha 为完整提交，risk 为 low/medium/high/unknown，build 和 tests 为 true，evidence 写审查与测试依据。回执只生成 merge 提案。桌面交付总览查看变更并核实验收，低风险按设置自动合入，其余须核实独立审查并人工确认合入。失败查收跟进任务，从总览重试。\n\n\
         ## 4. 完成并回执\n\n\
         ```text\n\
         krabo item done <id> --expected-version <v> [--verdict <pass|changes_requested|reject>] [--note \"<说明>\" | --note-file <utf8-path>]\n\
         ```\n\n\
         说明：\n\
         - `reassign` 与 `done` 必须传入 `--expected-version <v>`（正整数）作为乐观锁，版本冲突时请先 `list` 获取最新 `version`。\n\
         - 多行或包含中文的说明推荐使用 `--note-file <utf8-path>`（与 `--note` 互斥），避免 PowerShell 转义与编码问题。\n",
        bot_id = rec.id
    )
}

fn render_default_soul_md(rec: &BotRecord) -> String {
    let role = {
        let trimmed = rec.system_prompt.trim();
        if trimmed.is_empty() {
            format!(
                "你是 {}，负责协助主人完成任务并保持回答清晰克制。",
                rec.name
            )
        } else {
            trimmed.to_owned()
        }
    };
    format!(
        "# {name}\n\n\
         {role}\n\n\
         ## Never\n\n\
         - 未经主人明确确认，不要修改外部内容（如评论、标签、PR、发布消息）；先只读检查并汇报。\n",
        name = rec.name
    )
}

fn render_default_memory_md() -> String {
    "# Memory\n\n每行一条事实，最新在前；长篇笔记放到 memory/<topic>.md。不要保存密钥或令牌。\n"
        .to_owned()
}

pub(crate) fn sanitize_bot_id(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "bot".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn sanitize_topic_name(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter_map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                Some(c.to_ascii_lowercase())
            } else if c.is_whitespace() {
                Some('-')
            } else {
                None
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn write_if_missing(path: &Path, content: &str) -> io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    atomic_write(path, content)
}

fn write_if_changed(path: &Path, content: &str) -> io::Result<()> {
    if let Ok(existing) = fs::read_to_string(path)
        && existing == content
    {
        return Ok(());
    }
    atomic_write(path, content)
}

pub(crate) fn atomic_write(path: &Path, content: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("file");
    let tmp = path.with_file_name(format!(".{file_name}.{seq}.tmp"));
    let mut file = fs::File::create_new(&tmp)?;
    file.write_all(content.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)
}

fn read_bounded_utf8(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_MD_READ_BYTES {
        return None;
    }
    fs::read_to_string(path).ok()
}

fn ensure_skill_link(link: &Path, target: &Path) {
    if link.exists() || fs::symlink_metadata(link).is_ok() {
        #[cfg(unix)]
        {
            // Repair stale symlinks left behind after migrating from legacy `ade-bots/`.
            if let Ok(existing) = fs::read_link(link) {
                let text = existing.to_string_lossy();
                let is_legacy = text.contains("/ade-bots/") || text.contains("\\ade-bots\\");
                if existing != target && (is_legacy || !existing.exists()) {
                    let _ = fs::remove_file(link);
                } else {
                    return;
                }
            } else {
                return;
            }
        }
        #[cfg(not(unix))]
        return;
    }
    let Some(parent) = link.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        let _ = std::os::unix::fs::symlink(target, link);
    }
}

struct MemoryCandidate {
    text: String,
    source: Option<String>,
    order: usize,
}

fn parse_memory_bullet(line: &str) -> Option<String> {
    let trimmed = line.trim();
    let rest = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))?;
    let body = rest.trim();
    (!body.is_empty()).then(|| body.to_owned())
}

fn normalize_fact(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn strip_leading_date(text: &str) -> String {
    let bytes = text.as_bytes();
    if bytes.len() >= 11
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b' '
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        text[11..].trim().to_owned()
    } else {
        text.to_owned()
    }
}

fn insert_newest_bullet(existing: &str, entry: &str) -> String {
    let mut lines: Vec<&str> = existing.lines().collect();
    if let Some(pos) = lines.iter().position(|l| parse_memory_bullet(l).is_some()) {
        lines.insert(pos, entry);
        let mut out = lines.join("\n");
        out.push('\n');
        return out;
    }
    let mut out = existing.trim_end().to_owned();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(entry);
    out.push('\n');
    out
}

fn tokenize_query(query: &str) -> Vec<String> {
    let mut out = HashSet::new();
    let mut word = String::new();
    let mut cjk: Vec<char> = Vec::new();

    for ch in query.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            word.push(ch.to_ascii_lowercase());
            flush_cjk(&mut cjk, &mut out);
        } else if !ch.is_ascii() && ch.is_alphanumeric() {
            flush_word(&mut word, &mut out);
            cjk.push(ch);
        } else {
            flush_word(&mut word, &mut out);
            flush_cjk(&mut cjk, &mut out);
        }
    }
    flush_word(&mut word, &mut out);
    flush_cjk(&mut cjk, &mut out);
    out.into_iter().collect()
}

fn flush_word(word: &mut String, out: &mut HashSet<String>) {
    if word.len() >= 2 {
        out.insert(std::mem::take(word));
    } else {
        word.clear();
    }
}

fn flush_cjk(cjk: &mut Vec<char>, out: &mut HashSet<String>) {
    if cjk.len() == 1 {
        out.insert(cjk[0].to_string());
    } else if cjk.len() >= 2 {
        for win in cjk.windows(2) {
            let mut bigram = String::with_capacity(8);
            bigram.push(win[0]);
            bigram.push(win[1]);
            out.insert(bigram);
        }
    }
    cjk.clear();
}

fn score_candidate(cand: &MemoryCandidate, tokens: &[String]) -> usize {
    let hay = match &cand.source {
        Some(topic) => format!("{topic} {}", cand.text).to_lowercase(),
        None => cand.text.to_lowercase(),
    };
    tokens
        .iter()
        .filter(|tok| hay.contains(tok.as_str()))
        .count()
}

fn today_utc_date() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = (secs / 86_400) as i64;
    // Howard Hinnant civil_from_days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn has_prefixed_token(text: &str, prefix: &str, min_tail: usize) -> bool {
    let bytes = text.as_bytes();
    let mut start = 0;
    while let Some(rel) = text[start..].find(prefix) {
        let idx = start + rel;
        let boundary_ok = idx == 0 || !is_token_char(bytes[idx - 1]);
        if boundary_ok {
            let tail = &bytes[idx + prefix.len()..];
            let len = tail.iter().take_while(|&&b| is_token_char(b)).count();
            if len >= min_tail {
                return true;
            }
        }
        start = idx + prefix.len();
    }
    false
}

fn has_aws_access_key(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut start = 0;
    while let Some(rel) = text[start..].find("AKIA") {
        let idx = start + rel;
        let boundary_ok = idx == 0 || !is_token_char(bytes[idx - 1]);
        if boundary_ok && idx + 20 <= bytes.len() {
            let tail = &bytes[idx + 4..idx + 20];
            let after_ok = idx + 20 == bytes.len() || !is_token_char(bytes[idx + 20]);
            if after_ok
                && tail
                    .iter()
                    .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
            {
                return true;
            }
        }
        start = idx + 4;
    }
    false
}

fn has_jwt_token(text: &str) -> bool {
    let mut start = 0;
    while let Some(rel) = text[start..].find("eyJ") {
        let idx = start + rel;
        let rest = &text[idx..];
        let mut parts = rest.split(|c: char| c.is_whitespace() || c == '"' || c == '\'');
        if let Some(candidate) = parts.next() {
            let segs: Vec<&str> = candidate.split('.').collect();
            if segs.len() == 3
                && segs
                    .iter()
                    .all(|s| s.len() >= 10 && s.bytes().all(is_token_char))
            {
                return true;
            }
        }
        start = idx + 3;
    }
    false
}

fn has_bearer_header(text: &str) -> bool {
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(idx) = lower.find("authorization") {
            let rest = lower[idx + "authorization".len()..].trim_start();
            if let Some(after_colon) = rest.strip_prefix(':') {
                let after_colon = after_colon.trim_start();
                if let Some(token) = after_colon.strip_prefix("bearer") {
                    let token = token.trim_start();
                    let len = token
                        .bytes()
                        .take_while(|&b| is_token_char(b) || b == b'.')
                        .count();
                    if len >= 16 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn has_secret_assignment(text: &str) -> bool {
    const KEYS: &[&str] = &[
        "api_key",
        "apikey",
        "secret",
        "password",
        "passwd",
        "access_token",
        "auth_token",
    ];
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        for key in KEYS {
            let mut start = 0;
            while let Some(rel) = lower[start..].find(key) {
                let idx = start + rel;
                let before_ok = idx == 0 || !is_token_char(lower.as_bytes()[idx - 1]);
                let after = idx + key.len();
                let rest = lower[after..].trim_start();
                if before_ok
                    && let Some(val) = rest
                        .strip_prefix('=')
                        .or_else(|| rest.strip_prefix(':'))
                        .map(str::trim_start)
                {
                    let bytes = val.as_bytes();
                    if let Some(&quote) = bytes.first().filter(|&&b| b == b'"' || b == b'\'') {
                        let inner = &bytes[1..];
                        if let Some(end) = inner.iter().position(|&b| b == quote)
                            && end >= 8
                            && !inner[..end].iter().any(u8::is_ascii_whitespace)
                        {
                            return true;
                        }
                    }
                }
                start = after;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use winc_agent::Backend;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "winc-ade-bot-home-{name}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_bot(workspace_dir: Option<PathBuf>) -> BotRecord {
        BotRecord {
            id: "bot-1".to_owned(),
            name: "小秘书".to_owned(),
            avatar: Some("mascot:B1".to_owned()),
            color: Some(2),
            backend: Backend::Codex,
            workspace_dir,
            system_prompt: "负责整理会话和任务".to_owned(),
            memory_enabled: true,
            sessions: Vec::new(),
            created_at: 1_700_000_000,
        }
    }

    #[test]
    fn resolves_configured_or_default_root() {
        assert_eq!(resolve_bots_root(None), default_bots_root());
        assert_eq!(resolve_bots_root(Some(Path::new(""))), default_bots_root());
        assert_eq!(
            resolve_bots_root(Some(Path::new("shared bots"))),
            PathBuf::from("shared bots")
        );
    }

    #[test]
    fn bot_json_round_trip_and_validation() {
        for backend in Backend::ALL {
            for optional in [false, true] {
                let mut bot = sample_bot(optional.then(|| PathBuf::from("project/机器人")));
                bot.backend = backend;
                bot.memory_enabled = optional;
                bot.system_prompt.clear();
                bot.created_at = 0;
                if !optional {
                    bot.avatar = None;
                    bot.color = None;
                }
                assert_eq!(parse_bot_json(&render_bot_json(&bot)), Some(bot));
            }
        }
        for raw in [
            "broken",
            r#"{"name":"x","agent":"codex"}"#,
            r#"{"id":"x","agent":"codex"}"#,
            r#"{"id":"","name":"x","agent":"codex"}"#,
            r#"{"id":"x","name":" ","agent":"codex"}"#,
            r#"{"id":"x","name":"x","agent":"unknown"}"#,
        ] {
            assert!(parse_bot_json(raw).is_none(), "{raw}");
        }
        assert!(
            parse_bot_json(r#"{"id":"x","name":"x","agent":"codex"}"#)
                .unwrap()
                .memory_enabled
        );
    }

    #[test]
    fn discovers_only_valid_direct_children_sorted_by_id() {
        let root = temp_root("discovery");
        for (dir, id) in [("first", "z"), ("last", "a")] {
            fs::create_dir(root.join(dir)).unwrap();
            let mut bot = sample_bot(None);
            bot.id = id.into();
            fs::write(root.join(dir).join("bot.json"), render_bot_json(&bot)).unwrap();
        }
        for dir in ["missing", "broken", "large"] {
            fs::create_dir(root.join(dir)).unwrap();
        }
        fs::write(root.join("broken/bot.json"), "broken").unwrap();
        fs::write(
            root.join("large/bot.json"),
            " ".repeat(MAX_MD_READ_BYTES as usize + 1),
        )
        .unwrap();
        fs::write(root.join("file"), "not a directory").unwrap();
        fs::create_dir_all(root.join("missing/nested")).unwrap();
        fs::write(
            root.join("missing/nested/bot.json"),
            render_bot_json(&sample_bot(None)),
        )
        .unwrap();
        assert_eq!(
            discover_bots_in_root(&root)
                .iter()
                .map(|b| b.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "z"]
        );
        assert!(discover_bots_in_root(&root.join("absent")).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn merges_shared_metadata_and_preserves_local_state() {
        let root = temp_root("merge");
        let local = sample_bot(Some(root.join("local-workspace")));
        let mut local_only = sample_bot(None);
        local_only.id = "local-only".into();
        let mut shared = sample_bot(Some(root.join("foreign-workspace")));
        shared.name = "shared".into();
        shared.backend = Backend::Claude;
        shared.avatar = None;
        shared.color = Some(5);
        shared.memory_enabled = false;
        shared.system_prompt.clear();
        shared.created_at = 0;
        let mut new = shared.clone();
        new.id = "new".into();
        let mut valid = shared.clone();
        valid.id = "valid".into();
        valid.workspace_dir = Some(root.clone());
        let merged = merge_discovered_bots(
            &[local.clone(), local_only.clone()],
            &[shared.clone(), new, valid.clone()],
        );
        let mut expected = local;
        expected.name = shared.name;
        expected.backend = shared.backend;
        expected.avatar = shared.avatar;
        expected.color = shared.color;
        expected.memory_enabled = shared.memory_enabled;
        assert_eq!(merged[0], expected);
        assert_eq!(merged[1], local_only);
        assert_eq!(merged[2].workspace_dir, None);
        assert_eq!(merged[3], valid);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gitignore_template_is_created_once() {
        let root = temp_root("gitignore").join("new-root");
        ensure_bots_root_gitignore(&root).unwrap();
        let path = root.join(".gitignore");
        let template = fs::read_to_string(&path).unwrap();
        assert!(
            template.starts_with(
                "**/AGENTS.md\n**/CLAUDE.md\n**/.agents/\n**/.claude/\n/*/.runtime/\n"
            )
        );
        assert!(template.contains("/*/schedules.json\n!/*/schedules.json/\n"));
        fs::write(&path, "user rules\n").unwrap();
        ensure_bots_root_gitignore(&root).unwrap();
        let patched = fs::read_to_string(&path).unwrap();
        assert!(patched.starts_with("user rules\n"));
        assert!(patched.contains("/*/schedules.json\n!/*/schedules.json/\n"));
        ensure_bots_root_gitignore(&root).unwrap();
        assert_eq!(patched, fs::read_to_string(path).unwrap());
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn ensures_default_files_and_preserves_user_edits() {
        let root = temp_root("defaults");
        let rec = sample_bot(None);
        let paths = ensure_bot_home(&root, &rec).unwrap();

        assert!(paths.bot_json.is_file());
        assert!(paths.agents_md.is_file());
        assert_eq!(
            fs::read_to_string(&paths.claude_md).unwrap(),
            "@AGENTS.md\n"
        );
        assert!(paths.soul_md.is_file());
        assert!(paths.memory_md.is_file());
        assert!(paths.memory_dir.is_dir());
        assert!(paths.skills_dir.is_dir());
        assert!(paths.skills_dir.join("dispatch").join("SKILL.md").is_file());
        assert!(paths.skills_dir.join("item").join("SKILL.md").is_file());

        let schedule_skill =
            fs::read_to_string(paths.skills_dir.join("schedule").join("SKILL.md")).unwrap();
        for command in ["list", "add", "toggle", "remove"] {
            assert!(schedule_skill.contains(&format!("schedule {command} --bot {}", rec.id)));
        }
        assert!(schedule_skill.contains("本机 `schedules.json`"));
        assert!(schedule_skill.contains("不随 Git 跨设备同步"));

        // Customize SOUL.md & MEMORY.md and tamper with managed AGENTS.md.
        fs::write(&paths.soul_md, "# 自定义人格\n").unwrap();
        fs::write(&paths.memory_md, "# Memory\n\n- 偏好简明结论\n").unwrap();
        fs::write(&paths.agents_md, "tampered").unwrap();

        let mut updated = rec;
        updated.name = "新秘书".to_owned();
        ensure_bot_home(&root, &updated).unwrap();

        // Managed files update; user-owned files stay untouched.
        assert!(
            fs::read_to_string(&paths.agents_md)
                .unwrap()
                .contains("新秘书")
        );
        assert!(
            fs::read_to_string(&paths.bot_json)
                .unwrap()
                .contains("新秘书")
        );
        assert_eq!(
            fs::read_to_string(&paths.soul_md).unwrap(),
            "# 自定义人格\n"
        );
        assert_eq!(
            fs::read_to_string(&paths.memory_md).unwrap(),
            "# Memory\n\n- 偏好简明结论\n"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn keeps_external_working_dir_clean() {
        let root = temp_root("external");
        let repo = temp_root("external-repo");
        fs::write(repo.join("AGENTS.md"), "repo-owned rules").unwrap();

        let rec = sample_bot(Some(repo.clone()));
        let paths = ensure_bot_home(&root, &rec).unwrap();

        assert_ne!(paths.home_dir, paths.working_dir);
        assert_eq!(paths.working_dir, repo);
        assert_eq!(
            fs::read_to_string(repo.join("AGENTS.md")).unwrap(),
            "repo-owned rules"
        );
        assert!(!repo.join("bot.json").exists());
        assert!(!repo.join("CLAUDE.md").exists());
        assert!(!repo.join("SOUL.md").exists());
        assert!(paths.bot_json.is_file());

        let ctx = build_bot_context(&paths, "", None, true).unwrap();
        assert!(ctx.contains("## Bot Home"));

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn memory_append_dedup_secret_filter_recall_and_forget() {
        let root = temp_root("memory");
        let rec = sample_bot(None);
        let paths = ensure_bot_home(&root, &rec).unwrap();

        // Secret blocked.
        let err = append_bot_memory(
            &paths.home_dir,
            "OpenAI key is sk-1234567890abcdefghijklmnop",
            None,
        )
        .unwrap_err();
        assert_eq!(err, BotMemoryError::SensitiveBlocked("openai_key"));

        // Normal append + dedup.
        assert!(matches!(
            append_bot_memory(&paths.home_dir, "回答优先给结论再给步骤", None).unwrap(),
            MemoryWriteResult::Added { .. }
        ));
        assert_eq!(
            append_bot_memory(&paths.home_dir, "回答优先给结论再给步骤", None).unwrap(),
            MemoryWriteResult::Duplicate
        );
        assert!(matches!(
            append_bot_memory(&paths.home_dir, "Rust crate 改动前先跑定位器", Some("rust"))
                .unwrap(),
            MemoryWriteResult::Added { .. }
        ));

        // Manually injected secret line is skipped at recall time.
        let mut raw = fs::read_to_string(&paths.memory_md).unwrap();
        raw.push_str("- token ghp_1234567890abcdefghijklmnop\n");
        fs::write(&paths.memory_md, raw).unwrap();

        let recall = recall_bot_memory(&paths.home_dir, "Rust crate", 5, 200);
        assert_eq!(recall.blocked_sensitive, 1);
        assert!(recall.formatted.contains("[rust]"));
        assert!(recall.formatted.contains("Rust crate"));
        assert!(!recall.formatted.contains("ghp_"));
        assert!(recall.token_estimate <= 200);

        // Forget permanently removes line.
        assert_eq!(forget_bot_memory(&paths.home_dir, "结论").unwrap(), 1);
        let after = fs::read_to_string(&paths.memory_md).unwrap();
        assert!(!after.contains("回答优先给结论再给步骤"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sanitizes_traversal_ids() {
        let root = temp_root("sanitize");
        let mut rec = sample_bot(None);
        rec.id = "../../escape".to_owned();
        let paths = BotHomePaths::from_record(&root, &rec);
        assert!(paths.home_dir.starts_with(&root));
        assert_eq!(paths.home_dir.parent(), Some(root.as_path()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn build_bot_context_injects_open_items_only_when_present() {
        let root = temp_root("open-items-ctx");
        let rec = sample_bot(None);
        let paths = ensure_bot_home(&root, &rec).unwrap();

        let empty_snap = crate::types::RuntimeSnapshot::default();
        let ctx_empty =
            build_bot_context_with_workspaces(&paths, "", None, false, Some(&empty_snap)).unwrap();
        assert!(!ctx_empty.contains("## Open Items"));

        let snap = crate::types::RuntimeSnapshot {
            items: vec![
                crate::types::BotItemRecord {
                    id: "item-1".to_owned(),
                    from_bot: "bot-2".to_owned(),
                    to_bot: rec.id.clone(),
                    worktree: None,
                    branch: Some("feat/polish".to_owned()),
                    kind: crate::types::BotItemKind::Review,
                    status: crate::types::BotItemStatus::Open,
                    title: "审查 Task 17".to_owned(),
                    verdict: None,
                    note: String::new(),
                    version: 2,
                    created_at: 100,
                    updated_at: 100,
                },
                crate::types::BotItemRecord {
                    id: "item-2".to_owned(),
                    from_bot: "bot-2".to_owned(),
                    to_bot: rec.id.clone(),
                    worktree: None,
                    branch: None,
                    kind: crate::types::BotItemKind::Task,
                    status: crate::types::BotItemStatus::Done,
                    title: "已完成".to_owned(),
                    verdict: Some(crate::types::BotItemVerdict::Pass),
                    note: String::new(),
                    version: 3,
                    created_at: 90,
                    updated_at: 95,
                },
            ],
            ..crate::types::RuntimeSnapshot::default()
        };
        let ctx = build_bot_context_with_workspaces(&paths, "", None, false, Some(&snap)).unwrap();
        assert!(ctx.contains("## Open Items"));
        assert!(ctx.contains("item-1"));
        assert!(ctx.contains("v2"));
        assert!(!ctx.contains("item-2"));

        let item_skill = fs::read_to_string(paths.skills_dir.join("item").join("SKILL.md"))
            .expect("read item SKILL.md");
        assert!(item_skill.contains("krabo item list"));
        assert!(item_skill.contains("--expected-version"));
        assert!(item_skill.contains("--note-file"));

        let _ = fs::remove_dir_all(&root);
    }
}
