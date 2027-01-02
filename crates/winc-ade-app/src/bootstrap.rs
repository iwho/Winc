//! 应用入口常量、外壳工厂、Bot 记录同步与系统目录打开辅助。

use super::*;

/// Krabo 默认窗口标题。
pub const APP_TITLE: &str = "Krabo";

/// Krabo 独立试用版默认窗口标题（与 [`APP_TITLE`] 一致）。
pub const KRABO_APP_TITLE: &str = APP_TITLE;

/// Krabo 独立的 Windows `AppUserModelID`。
pub const APP_USER_MODEL_ID: &str = "dev.krabo.app";

/// ADE 旧入口的单实例锁与管道前缀（保留兼容，避免与现有实例冲突）。
pub const INSTANCE_NAME: &str = "winc-ade";

/// Krabo 正式主程序与试用入口的单实例锁与管道前缀。
pub const KRABO_INSTANCE_NAME: &str = "krabo";

/// 按可执行文件名解析启动选项：显示标题统一为 `Krabo`，保留旧入口与 `krabo` 入口各自的单实例锁。
#[must_use]
pub(crate) fn shell_options_for_executable(exe_stem: Option<&str>) -> ShellOptions {
    let is_krabo = exe_stem.is_some_and(|stem| stem.eq_ignore_ascii_case("krabo"));
    let instance_name = if is_krabo {
        KRABO_INSTANCE_NAME
    } else {
        INSTANCE_NAME
    };
    ShellOptions {
        title: APP_TITLE.to_owned(),
        app_id: Some(APP_USER_MODEL_ID.to_owned()),
        instance_name: Some(instance_name.to_owned()),
        skip_classic_restore: true,
    }
}

/// 构造 Krabo / `winc-ade` 启动选项（与经典 `winc` 隔离进程身份与现场状态）。
#[must_use]
pub fn shell_options() -> ShellOptions {
    let exe_stem = std::env::current_exe()
        .ok()
        .and_then(|path| path.file_stem().map(|s| s.to_string_lossy().into_owned()));
    shell_options_for_executable(exe_stem.as_deref())
}

/// 构造挂载到 [`winc_app::run_with_shell`] 的外壳工厂。
pub fn shell_factory() -> ShellFactory {
    Box::new(|wake| Box::new(WincAdeShell::new(wake)))
}

#[derive(Clone)]
pub(crate) enum AppWake {
    Host(ShellWake),
    #[cfg(test)]
    Noop,
}
impl AppWake {
    pub(crate) fn wake(&self) {
        match self {
            Self::Host(wake) => wake.wake(),
            #[cfg(test)]
            Self::Noop => {}
        }
    }
}

pub(crate) struct BotSyncResult {
    pub(crate) root: PathBuf,
    pub(crate) url: String,
    pub(crate) result: Result<BotSyncOutcome, BotSyncError>,
}


pub(crate) fn next_free_bot_color(existing: &[BotRecord]) -> u8 {
    let len = draw::BADGE_COLOR_COUNT;
    let mut taken = vec![false; len];
    for rec in existing {
        let slot = rec
            .color
            .map(usize::from)
            .filter(|&s| s < len)
            .unwrap_or_else(|| draw::badge_slot_hash(&rec.name, len));
        taken[slot] = true;
    }
    let start = existing.len() % len;
    (0..len)
        .map(|offset| (start + offset) % len)
        .find(|&candidate| !taken[candidate])
        .unwrap_or(start) as u8
}

pub(crate) fn unread_worktrees<'a>(
    viewed: &mut BTreeMap<(String, String), Instant>,
    sessions: &'a [ShellAgentSession],
    active: Option<&Path>,
) -> BTreeSet<&'a Path> {
    let mut unread = BTreeSet::new();
    for session in sessions {
        let Some(done) = session.completed_at else {
            continue;
        };
        if session.bot_id.is_some() {
            continue;
        }
        let path = session.worktree.as_path();
        let key = (session.backend_key.to_owned(), session.id.clone());
        if viewed.get(&key).is_some_and(|seen| *seen >= done) {
            continue;
        }
        if active == Some(path) && session.active {
            viewed.insert(key, done);
        } else {
            unread.insert(path);
        }
    }
    unread
}

pub(crate) fn unread_bots<'a>(
    viewed: &mut BTreeMap<(String, String), Instant>,
    sessions: &'a [ShellAgentSession],
    active_bot_id: Option<&str>,
) -> BTreeSet<&'a str> {
    let mut unread = BTreeSet::new();
    for session in sessions {
        let Some(bot_id) = session.bot_id.as_deref() else {
            continue;
        };
        let Some(done) = session.completed_at else {
            continue;
        };
        let key = (session.backend_key.to_owned(), session.id.clone());
        if viewed.get(&key).is_some_and(|seen| *seen >= done) {
            continue;
        }
        if active_bot_id == Some(bot_id) && session.active {
            viewed.insert(key, done);
        } else {
            unread.insert(bot_id);
        }
    }
    unread
}

pub(crate) fn bot_entry_from_record_with_collapsed(rec: &BotRecord, collapsed: bool) -> BotEntry {
    let preview = if rec.system_prompt.trim().is_empty() {
        t!("ade-nav-default-client", client = rec.backend.name())
    } else {
        rec.system_prompt.trim().to_owned()
    };
    BotEntry {
        has_repository: rec.workspace_dir.is_some(),
        id: rec.id.clone(),
        name: rec.name.clone(),
        avatar: rec.avatar.clone(),
        color: rec.color,
        preview,
        backend: rec.backend,
        collapsed,
    }
}

pub(crate) fn bot_entry_from_record(rec: &BotRecord) -> BotEntry {
    bot_entry_from_record_with_collapsed(rec, nav_tree_prefs::DEFAULT_BOT_COLLAPSED)
}

/// Shared startup/refresh path: discover before rebuilding machine-local managed files.
pub(crate) fn sync_bot_records_from_root(
    root: &Path,
    existing: &[BotRecord],
) -> (Vec<BotRecord>, Vec<String>) {
    let mut errors = Vec::new();
    if root.exists()
        && let Err(err) = ensure_bots_root_gitignore(root)
    {
        errors.push(format!("Bot .gitignore: {err}"));
    }
    let records = merge_discovered_bots(existing, &discover_bots_in_root(root));
    for rec in &records {
        if let Err(err) = ensure_bot_home(root, rec) {
            errors.push(format!("Bot {}: {err}", rec.id));
        }
    }
    (records, errors)
}

#[derive(Clone, Copy)]
pub(crate) enum FolderPurpose {
    Project,
    BotWorkspace,
    BotsRoot,
}

pub(crate) fn ensure_bot_workspace(root: &Path, rec: &BotRecord) -> BotHomePaths {
    ensure_bot_home(root, rec).unwrap_or_else(|_| {
        let paths = BotHomePaths::from_record(root, rec);
        let _ = std::fs::create_dir_all(&paths.home_dir);
        paths
    })
}

pub(crate) fn bot_session_context(
    root: &Path,
    rec: &BotRecord,
    snapshot: Option<&RuntimeSnapshot>,
) -> Option<String> {
    let paths = ensure_bot_workspace(root, rec);
    build_bot_context_with_workspaces(
        &paths,
        &rec.system_prompt,
        None,
        rec.memory_enabled,
        snapshot,
    )
}

pub(crate) fn open_dir_in_os(dir: &Path) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(dir).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(dir).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
    }
}
