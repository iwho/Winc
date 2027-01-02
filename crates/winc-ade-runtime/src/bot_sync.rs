//! Non-interactive Git synchronization for shared Bot homes.
use crate::bot_home::{check_text_sensitive, ensure_bots_root_gitignore};
use std::{
    fmt, fs,
    path::Path,
    process::{Command, Output},
};

#[derive(Debug, Clone, PartialEq, Eq)]
/// Synchronization failures; credentials are handled by system Git.
pub enum BotSyncError {
    /// Unsupported or unsafe repository URL.
    InvalidUrl(String),
    /// Existing files require manual repository setup.
    DirectoryNotEmptyNotRepo,
    /// Origin differs from the configured URL.
    RemoteMismatch {
        /// Existing origin URL (empty when missing).
        current: String,
        /// Configured repository URL.
        expected: String,
    },
    /// A pending text file matches a secret rule.
    SensitiveContent {
        /// Relative file path.
        path: String,
        /// Matched secret rule.
        reason: String,
    },
    /// Pull cannot reconcile local and remote history.
    Conflict(String),
    /// Git or filesystem operation failed.
    GitFailed {
        /// Failed operation.
        op: &'static str,
        /// Diagnostic output.
        detail: String,
    },
}
impl fmt::Display for BotSyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DirectoryNotEmptyNotRepo => {
                write!(f, "目录非空且不是 Git 仓库，请选择空目录或手动处理")
            }
            Self::InvalidUrl(_) => {
                write!(f, "仓库地址无效，请使用不含凭据、查询参数或片段的 Git 地址")
            }
            Self::RemoteMismatch { current, expected } => {
                write!(
                    f,
                    "仓库绑定不一致：当前 origin 为 {current}，配置为 {expected}"
                )
            }
            Self::SensitiveContent { path, reason } => {
                write!(f, "检测到敏感内容，已停止推送：{path}（{reason}）")
            }
            Self::Conflict(detail) => write!(f, "同步发生冲突，请手动解决后重试：{detail}"),
            Self::GitFailed { op, detail } => write!(f, "Git 同步失败（{op}）：{detail}"),
        }
    }
}
impl std::error::Error for BotSyncError {}
#[derive(Debug, Clone, PartialEq, Eq)]
/// Actions completed by a successful synchronization.
pub struct BotSyncOutcome {
    /// Repository was cloned.
    pub cloned: bool,
    /// Remote history was pulled.
    pub pulled: bool,
    /// Local changes were committed.
    pub committed: bool,
    /// Local commits were pushed.
    pub pushed: bool,
    /// Short user-facing synchronization status.
    pub message: String,
}
/// Trims and validates an allowed Git repository URL.
pub fn normalize_repo_url(raw: &str) -> Option<String> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let url = raw.trim();
    if url.is_empty()
        || url.starts_with('-')
        || url.contains(['?', '#'])
        || !["https://", "http://", "ssh://", "git@", "file://"]
            .iter()
            .any(|p| url.starts_with(p) && url.len() > p.len())
    {
        return None;
    }
    for scheme in ["http://", "https://", "ssh://"] {
        if let Some(rest) = url.strip_prefix(scheme)
            && rest.split('/').next().unwrap_or_default().contains('@')
        {
            return None;
        }
    }
    Some(url.to_owned())
}
/// Whether a Git repository URL is supported.
pub fn is_valid_git_repo_url(url: &str) -> bool {
    normalize_repo_url(url).is_some()
}
fn comparable(url: &str) -> String {
    url.trim()
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .to_owned()
}
fn failure(op: &'static str, e: impl fmt::Display) -> BotSyncError {
    BotSyncError::GitFailed {
        op,
        detail: e.to_string(),
    }
}
fn command(root: &Path) -> Command {
    let mut c = Command::new("git");
    // A launcher may itself run inside a worktree. Never let its repository
    // selection override the explicitly bound Bot root.
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        c.env_remove(key);
    }
    c.args([
        "-c",
        "submodule.recurse=false",
        "-c",
        "fetch.recurseSubmodules=false",
        "-c",
        "push.recurseSubmodules=no",
    ])
    .arg("-C")
    .arg(root)
    .env("GIT_TERMINAL_PROMPT", "0")
    .env("LC_ALL", "C");
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
    c
}
fn run(root: &Path, args: &[&str]) -> Result<Output, BotSyncError> {
    let mut c = command(root);
    if crate::is_online_git_args(args) {
        winc_editor::proxy::apply_for_checked(&mut c, winc_editor::proxy::Scope::Git)
            .map_err(|e| failure("proxy", e))?;
    }
    c.args(args).output().map_err(|e| failure("git", e))
}
fn detail(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}
fn checked(root: &Path, op: &'static str, args: &[&str]) -> Result<Output, BotSyncError> {
    let o = run(root, args)?;
    if o.status.success() {
        Ok(o)
    } else {
        Err(failure(op, detail(&o)))
    }
}
fn ignore(root: &Path) -> Result<(), BotSyncError> {
    ensure_bots_root_gitignore(root).map_err(|e| failure("gitignore", e))
}
/// Clones an empty directory or verifies its existing origin without rewriting it.
///
/// # Errors
/// Returns URL, Git command, or repository binding errors.
pub fn ensure_bots_repo_bound(root: &Path, repo_url: &str) -> Result<bool, BotSyncError> {
    let url =
        normalize_repo_url(repo_url).ok_or_else(|| BotSyncError::InvalidUrl(repo_url.into()))?;
    if root.join(".git").exists() {
        let o = run(root, &["remote", "get-url", "origin"])?;
        let current = String::from_utf8_lossy(&o.stdout).trim().to_owned();
        if !o.status.success() || comparable(&current) != comparable(&url) {
            return Err(BotSyncError::RemoteMismatch {
                current,
                expected: url,
            });
        }
        ignore(root)?;
        return Ok(false);
    }
    if root.exists()
        && fs::read_dir(root)
            .map_err(|e| failure("read directory", e))?
            .next()
            .is_some()
    {
        return Err(BotSyncError::DirectoryNotEmptyNotRepo);
    }
    let absolute = std::path::absolute(root).map_err(|e| failure("path", e))?;
    let parent = absolute
        .parent()
        .ok_or_else(|| failure("path", "missing parent"))?;
    fs::create_dir_all(parent).map_err(|e| failure("mkdir", e))?;
    let mut c = command(parent);
    winc_editor::proxy::apply_for_checked(&mut c, winc_editor::proxy::Scope::Git)
        .map_err(|e| failure("proxy", e))?;
    let o = c
        .arg("clone")
        .arg("--")
        .arg(&url)
        .arg(&absolute)
        .output()
        .map_err(|e| failure("clone", e))?;
    if !o.status.success() {
        return Err(failure("clone", detail(&o)));
    }
    ignore(root)?;
    Ok(true)
}
fn is_bot_schedules_json(path: &str) -> bool {
    let mut parts = path.split('/');
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(bot), Some("schedules.json"), None) if !bot.is_empty()
    )
}
fn local_only_sync_path(path: &str) -> bool {
    crate::maintenance::transient(path) || is_bot_schedules_json(path)
}
// Porcelain -z emits destination first for renames, followed by the source.
fn scan_changes(root: &Path) -> Result<bool, BotSyncError> {
    let o = checked(root, "status", &["status", "--porcelain", "-z", "-uall"])?;
    let mut entries = o.stdout.split(|b| *b == 0).filter(|p| !p.is_empty());
    while let Some(entry) = entries.next() {
        if entry.len() < 4 {
            return Err(failure("status", "invalid porcelain entry"));
        }
        if entry[..2].iter().any(|b| *b == b'R' || *b == b'C') {
            entries.next();
        }
        let path = std::str::from_utf8(&entry[3..]).map_err(|e| failure("status path", e))?;
        if local_only_sync_path(path) {
            continue;
        }
        let full = root.join(path);
        if !full.exists() {
            continue;
        }
        let meta = fs::symlink_metadata(&full).map_err(|e| failure("scan", e))?;
        if !meta.is_file() || meta.len() > 2 * 1024 * 1024 {
            continue;
        }
        let bytes = fs::read(&full).map_err(|e| failure("scan", e))?;
        if bytes.contains(&0) {
            continue;
        }
        if let Ok(text) = std::str::from_utf8(&bytes)
            && let Err(reason) = check_text_sensitive(text)
        {
            return Err(BotSyncError::SensitiveContent {
                path: path.into(),
                reason: reason.into(),
            });
        }
    }
    Ok(!o.stdout.is_empty())
}
/// Synchronizes Bot files with origin, scanning pending text before committing.
///
/// # Errors
/// Returns Git, file access, or content validation errors.
pub fn sync_bots_repo(
    root: &Path,
    repo_url: &str,
    auto_push: bool,
    commit_message: Option<&str>,
) -> Result<BotSyncOutcome, BotSyncError> {
    let cloned = ensure_bots_repo_bound(root, repo_url)?;
    let mut result = BotSyncOutcome {
        cloned,
        pulled: false,
        committed: false,
        pushed: false,
        message: "同步完成".into(),
    };
    if cloned {
        result.message = "已克隆 Bot 仓库".into();
        return Ok(result);
    }
    if !run(root, &["diff", "--cached", "--quiet"])?
        .status
        .success()
    {
        return Err(failure("index", "暂存区非空，已暂停同步"));
    }
    let files = checked(
        root,
        "files",
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )?;
    let retained = files
        .stdout
        .split(|b| *b == 0)
        .filter_map(|b| std::str::from_utf8(b).ok())
        .filter(|path| {
            matches!(path.split('/').nth(1), Some(".runtime"))
                && matches!(path.split('/').nth(2), Some("tmp" | "logs" | "dispatch"))
                && !crate::maintenance::transient(path)
        })
        .count();
    if retained > 0 {
        result.message = format!("同步完成，保留 {retained} 个未确认的运行目录文件");
    }
    let skip: Vec<_> = files
        .stdout
        .split(|b| *b == 0)
        .filter_map(|b| std::str::from_utf8(b).ok())
        .filter(|p| {
            local_only_sync_path(p)
                && root.join(p).symlink_metadata().is_ok_and(|m| m.is_file())
                && root
                    .join(p)
                    .parent()
                    .is_some_and(crate::maintenance::safe_dir)
        })
        .collect();
    if auto_push && (scan_changes(root)? || !skip.is_empty()) {
        // Reserve the real index while Git operates on a disposable copy.
        let location = checked(root, "index", &["rev-parse", "--absolute-git-dir"])?;
        let dir = std::path::PathBuf::from(
            std::str::from_utf8(&location.stdout)
                .map_err(|e| failure("index", e))?
                .trim_end_matches(['\r', '\n']),
        );
        let index = dir.join("index");
        let lock = dir.join("index.lock");
        let mut reservation = fs::File::create_new(&lock).map_err(|e| failure("index", e))?;
        let outcome = (|| {
            if !run(root, &["diff", "--cached", "--quiet"])?
                .status
                .success()
            {
                return Err(failure("index", "暂存区非空，已暂停同步"));
            }
            if index.try_exists().map_err(|e| failure("index", e))? {
                let mut source = fs::File::open(&index).map_err(|e| failure("index", e))?;
                std::io::copy(&mut source, &mut reservation).map_err(|e| failure("index", e))?;
            }
            drop(reservation);
            let stage = |op, args: &[&str]| {
                let o = command(root)
                    .env("GIT_INDEX_FILE", &lock)
                    .args(args)
                    .output()
                    .map_err(|e| failure(op, e))?;
                if o.status.success() {
                    Ok(o)
                } else {
                    Err(failure(op, detail(&o)))
                }
            };
            if !index.exists() {
                stage("index", &["read-tree", "--empty"])?;
            }
            let excludes: Vec<_> = skip
                .iter()
                .map(|p| format!(":(exclude,literal){p}"))
                .collect();
            let mut args = vec!["add", "-A", "--", "."];
            args.extend(excludes.iter().map(String::as_str));
            stage("add", &args)?;
            for &path in &skip {
                stage(
                    "untrack",
                    &[
                        "--literal-pathspecs",
                        "rm",
                        "--cached",
                        "--ignore-unmatch",
                        "--",
                        path,
                    ],
                )?;
            }
            let diff = stage("diff", &["diff", "--cached", "--name-only", "-z"])?;
            if !diff.stdout.is_empty() {
                stage(
                    "commit",
                    &[
                        "commit",
                        "-m",
                        commit_message.unwrap_or("chore(bots): auto sync"),
                    ],
                )?;
                result.committed = true;

                fs::rename(&lock, &index).map_err(|e| failure("index", e))?;
            }
            Ok(())
        })();
        if !result.committed {
            let _ = fs::remove_file(lock);
        }
        outcome?;
    }
    checked(root, "fetch", &["fetch", "origin"])?;
    let branch = checked(root, "branch", &["symbolic-ref", "--short", "HEAD"])?;
    let branch = String::from_utf8_lossy(&branch.stdout).trim().to_owned();
    let remote = format!("refs/remotes/origin/{branch}");
    let target = if run(root, &["rev-parse", "--verify", &remote])?
        .status
        .success()
    {
        Some(remote)
    } else {
        None
    };
    if target.is_some() {
        let args = vec![
            "pull",
            if auto_push { "--rebase" } else { "--ff-only" },
            "origin",
            &branch,
        ];
        // Keep local copies of excluded files if pull removes them (for both pull-only and auto-push).
        let mut copies = Vec::new();
        for name in &skip {
            let path = root.join(name);
            if !path.try_exists().map_err(|e| failure("backup", e))? {
                continue;
            }
            if !crate::maintenance::safe_dir(path.parent().unwrap_or(root))
                || path.is_symlink()
                || !path.is_file()
            {
                return Err(failure("backup", "unsafe transient path"));
            }
            copies.push((
                path.clone(),
                fs::File::open(path).map_err(|e| failure("backup", e))?,
            ));
        }
        // A pull-only client may have default ignore rules appended locally by
        // ensure_bots_repo_bound before another device commits those same rules.
        let mut reverted_gitignore = false;
        if !auto_push {
            let gitignore_path = root.join(".gitignore");
            if !gitignore_path.is_symlink()
                && gitignore_path.is_file()
                && let Ok(current) = fs::read_to_string(&gitignore_path)
                && let Ok(head_out) = run(root, &["show", "HEAD:.gitignore"])
                && head_out.status.success()
                && let Ok(head_text) = String::from_utf8(head_out.stdout)
                && current != head_text
                && current.replace("\r\n", "\n")
                    == crate::bot_home::merge_bots_root_gitignore(&head_text.replace("\r\n", "\n"))
            {
                fs::write(&gitignore_path, &head_text).map_err(|e| failure("gitignore", e))?;
                reverted_gitignore = true;
            }
        }
        let o = run(root, &args)?;
        if reverted_gitignore {
            ignore(root)?;
        }
        for (path, mut source) in copies {
            if path.try_exists().map_err(|e| failure("restore", e))? {
                continue;
            }
            let parent = path.parent().unwrap_or(root);
            for dir in parent
                .ancestors()
                .take_while(|p| *p != root)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
            {
                if !dir.try_exists().map_err(|e| failure("restore", e))? {
                    fs::create_dir(dir).map_err(|e| failure("restore", e))?
                }
                if !crate::maintenance::safe_dir(dir) {
                    return Err(failure("restore", "unsafe transient parent"));
                }
            }
            let mut dest = fs::File::create_new(path).map_err(|e| failure("restore", e))?;
            std::io::copy(&mut source, &mut dest).map_err(|e| failure("restore", e))?;
        }
        if !o.status.success() {
            let mut rebasing = false;
            for state in ["rebase-merge", "rebase-apply"] {
                let path = checked(root, "rebase state", &["rev-parse", "--git-path", state])?;
                let path = String::from_utf8_lossy(&path.stdout);
                rebasing |= root.join(path.trim()).exists();
            }
            if auto_push && rebasing {
                checked(root, "rebase abort", &["rebase", "--abort"])?;
            }
            let diagnostic = detail(&o);
            let lower = diagnostic.to_ascii_lowercase();
            if rebasing
                || [
                    "conflict",
                    "divergent",
                    "fast-forward",
                    "cannot rebase",
                    "overwritten",
                    "unmerged",
                ]
                .iter()
                .any(|s| lower.contains(s))
            {
                return Err(BotSyncError::Conflict(diagnostic));
            }
            return Err(failure("pull", diagnostic));
        }
        result.pulled = true;
    }
    if auto_push
        && run(root, &["rev-parse", "--verify", "HEAD"])?
            .status
            .success()
    {
        let ahead = if let Some(target) = target {
            let range = format!("{target}..HEAD");
            let o = checked(root, "ahead", &["rev-list", "--count", &range])?;
            String::from_utf8_lossy(&o.stdout).trim() != "0"
        } else {
            true
        };
        if ahead {
            let refspec = format!("HEAD:refs/heads/{branch}");
            checked(root, "push", &["push", "origin", &refspec])?;
            result.pushed = true;
        }
    }
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    struct Fixture {
        base: PathBuf,
        url: String,
    }
    impl Fixture {
        fn new() -> Self {
            let base = std::env::temp_dir().join(format!(
                "bot-sync-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&base).unwrap();
            checked(
                &base,
                "init",
                &["init", "--bare", "--initial-branch=main", "remote.git"],
            )
            .unwrap();
            let url = format!(
                "file:///{}",
                base.join("remote.git")
                    .to_string_lossy()
                    .replace('\\', "/")
                    .trim_start_matches('/')
            );
            Self { base, url }
        }
        fn clone_to(&self, name: &str) -> PathBuf {
            let root = self.base.join(name);
            assert!(ensure_bots_repo_bound(&root, &self.url).unwrap());
            checked(&root, "config", &["config", "user.name", "Bot Test"]).unwrap();
            checked(
                &root,
                "config",
                &["config", "user.email", "bot@example.invalid"],
            )
            .unwrap();
            root
        }
        fn sync(&self, root: &Path) -> BotSyncOutcome {
            sync_bots_repo(root, &self.url, true, None).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }
    #[test]
    fn sync_uses_bound_origin_despite_other_upstream_and_push_defaults() {
        let f = Fixture::new();
        let root = f.clone_to("bots");
        fs::write(root.join("SOUL.md"), "initial\n").unwrap();
        f.sync(&root);
        checked(
            &root,
            "config",
            &["config", "branch.main.remote", "unrelated"],
        )
        .unwrap();
        checked(
            &root,
            "config",
            &["config", "branch.main.merge", "refs/heads/other"],
        )
        .unwrap();
        checked(
            &root,
            "config",
            &["config", "remote.pushDefault", "unrelated"],
        )
        .unwrap();
        checked(
            &root,
            "config",
            &["config", "remote.origin.push", "HEAD:refs/heads/wrong"],
        )
        .unwrap();
        fs::write(root.join("SOUL.md"), "updated\n").unwrap();
        let outcome = f.sync(&root);
        assert!(outcome.pulled && outcome.pushed);
        let other = f.clone_to("verify");
        assert_eq!(
            fs::read_to_string(other.join("SOUL.md")).unwrap().trim(),
            "updated"
        );
        assert!(
            !run(
                &root,
                &["rev-parse", "--verify", "refs/remotes/origin/wrong"]
            )
            .unwrap()
            .status
            .success()
        );
    }

    #[test]
    fn commit_failure_recovers() {
        let f = Fixture::new();
        let root = f.clone_to("retry");
        fs::write(root.join("note"), "user").unwrap();
        checked(&root, "add", &["add", "note"]).unwrap();
        let staged = || {
            checked(&root, "diff", &["diff", "--cached", "--binary"])
                .unwrap()
                .stdout
        };
        let before = staged();
        assert!(!before.is_empty());
        assert!(sync_bots_repo(&root, &f.url, true, None).is_err());
        assert_eq!(before, staged());
        checked(&root, "reset", &["reset"]).unwrap();
        checked(&root, "config", &["config", "user.name", ""]).unwrap();
        assert!(sync_bots_repo(&root, &f.url, true, None).is_err());
        assert!(staged().is_empty());
        checked(&root, "config", &["config", "user.name", "Bot Test"]).unwrap();
        assert!(f.sync(&root).committed);
        assert_eq!(
            fs::read_to_string(f.clone_to("verify").join("note")).unwrap(),
            "user"
        );
    }
    #[test]
    fn legacy_untrack() {
        let f = Fixture::new();
        let root = f.clone_to("a");
        let name = "bot/inspect-aaaaaaaa-1111-2222-3333-bbbbbbbbbbbb.err";
        fs::create_dir(root.join("bot")).unwrap();
        let wake = "bot/wake123-AAAAAAAA-1111-2222-3333-bbbbbbbbbbbb.out";
        let keep = [
            "bot/.runtime/dispatch/evidence.json",
            "bot/.runtime/dispatch/task.out",
            "bot/.runtime/tmp/notes",
            "bot/.runtime/logs/sub/home.log",
            "bot/memory/home.log",
        ];
        for file in keep {
            fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            fs::write(root.join(file), "keep").unwrap();
        }
        let mut legacy = vec![name.to_owned(), wake.to_owned()];
        legacy.extend(
            crate::maintenance::HOME_LOGS
                .iter()
                .map(|n| format!("bot/{n}")),
        );
        for file in &legacy {
            fs::write(root.join(file), "local").unwrap();
        }
        fs::write(root.join(".gitignore"), "# custom").unwrap();
        checked(&root, "add", &["add", "-f", "bot"]).unwrap();
        assert!(sync_bots_repo(&root, &f.url, true, None).is_err());
        checked(&root, "commit", &["commit", "-m", "legacy"]).unwrap();
        checked(&root, "add", &["add", ".gitignore"]).unwrap();
        checked(&root, "commit", &["commit", "-m", "rules"]).unwrap();
        checked(&root, "push", &["push", "origin", "HEAD"]).unwrap();
        let peer = f.clone_to("peer");
        assert!(f.sync(&root).message.contains("保留 4 个"));
        sync_bots_repo(&peer, &f.url, false, None).unwrap();
        for file in keep {
            checked(&root, "tracked", &["ls-files", "--error-unmatch", file]).unwrap();
            assert_eq!(fs::read_to_string(peer.join(file)).unwrap(), "keep");
        }
        assert_eq!(fs::read_to_string(peer.join(name)).unwrap(), "local");
        assert!(root.join(name).exists());
        assert!(
            checked(&root, "ls", &["ls-files", name])
                .unwrap()
                .stdout
                .is_empty()
        );
        let rules = fs::read_to_string(root.join(".gitignore")).unwrap();
        assert!(rules.contains("# custom"));
        for file in &legacy {
            assert_eq!(fs::read_to_string(peer.join(file)).unwrap(), "local");
            assert!(
                checked(&root, "ls", &["ls-files", file])
                    .unwrap()
                    .stdout
                    .is_empty()
            );
            checked(&root, "ignored", &["check-ignore", "--no-index", file]).unwrap();
        }
        for file in [
            "bot/home-user.log".into(),
            format!("{name}/notes"),
            "bot/memory/home-error.log".into(),
            wake.replace("123", "1a2"),
            wake.replace("123", ""),
            wake.replace("AAAA", "ZZZZ"),
            name.replace("err", "txt"),
        ] {
            assert_eq!(
                run(&root, &["check-ignore", "--no-index", &file])
                    .unwrap()
                    .status
                    .code(),
                Some(1),
                "{file}"
            );
        }
        f.sync(&root);
        assert_eq!(rules, fs::read_to_string(root.join(".gitignore")).unwrap());
    }
    #[test]
    fn urls() {
        for raw in [
            "",
            "  ",
            "-upload-pack=x",
            "https://x\n",
            "https://",
            "https://host/repo?token=secret",
            "https://host/repo#fragment",
            "git@host:repo?query",
            "file:///tmp/repo#fragment",
            "https://token@host/repo",
            "http://token@host/repo",
            "ssh://user:pass@host/repo",
            "ssh://git@host/repo",
        ] {
            assert!(!is_valid_git_repo_url(raw));
        }
        for raw in [
            "https://host/repo",
            "http://host/repo",
            "ssh://host/repo",
            "git@host:repo",
            "file:///tmp/repo",
        ] {
            assert!(is_valid_git_repo_url(raw));
        }
        assert_eq!(
            normalize_repo_url(" https://host/a.git/ ").unwrap(),
            "https://host/a.git/"
        );
        assert_eq!(
            comparable("https://host/a.git/"),
            comparable("https://host/a")
        );
    }
    #[test]
    fn binding_protects_existing_files_and_origin() {
        let f = Fixture::new();
        let root = f.base.join("nonempty");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("keep"), "keep").unwrap();
        assert_eq!(
            ensure_bots_repo_bound(&root, &f.url),
            Err(BotSyncError::DirectoryNotEmptyNotRepo)
        );
        assert_eq!(fs::read_to_string(root.join("keep")).unwrap(), "keep");
        assert!(!root.join(".git").exists());
        let a = f.clone_to("a");
        assert!(a.join(".gitignore").exists());
        assert!(!ensure_bots_repo_bound(&a, &format!("{}/", f.url)).unwrap());
        assert!(matches!(
            ensure_bots_repo_bound(&a, "https://example.invalid/other"),
            Err(BotSyncError::RemoteMismatch { .. })
        ));
        assert_eq!(
            String::from_utf8_lossy(&run(&a, &["remote", "get-url", "origin"]).unwrap().stdout)
                .trim(),
            f.url
        );
        let empty = f.base.join("empty");
        fs::create_dir(&empty).unwrap();
        assert!(ensure_bots_repo_bound(&empty, &f.url).unwrap());
    }
    #[test]
    fn round_trip_rebase_sensitive_and_conflict() {
        let f = Fixture::new();
        let a = f.clone_to("a");
        fs::write(a.join("SOUL.md"), "initial\n").unwrap();
        let outcome = f.sync(&a);
        assert!(outcome.committed && outcome.pushed);
        let b = f.clone_to("b");
        fs::write(a.join("SOUL.md"), "from a\n").unwrap();
        f.sync(&a);
        assert!(f.sync(&b).pulled);
        assert_eq!(
            fs::read_to_string(b.join("SOUL.md"))
                .unwrap()
                .replace("\r\n", "\n"),
            "from a\n"
        );
        fs::write(a.join("a.md"), "a").unwrap();
        f.sync(&a);
        fs::write(b.join("b.md"), "b").unwrap();
        assert!(f.sync(&b).pushed);
        f.sync(&a);
        assert!(a.join("b.md").exists());
        let before = run(&a, &["rev-parse", "HEAD"]).unwrap().stdout;
        let remote_before = run(&a, &["ls-remote", "origin", "refs/heads/main"])
            .unwrap()
            .stdout;
        fs::write(
            a.join("MEMORY.md"),
            "sk-abcdefghijklmnopqrstuvwxyz0123456789",
        )
        .unwrap();
        assert!(matches!(
            sync_bots_repo(&a, &f.url, true, None),
            Err(BotSyncError::SensitiveContent { .. })
        ));
        assert_eq!(run(&a, &["rev-parse", "HEAD"]).unwrap().stdout, before);
        assert!(
            run(&a, &["diff", "--cached", "--quiet"])
                .unwrap()
                .status
                .success()
        );
        assert_eq!(
            run(&a, &["ls-remote", "origin", "refs/heads/main"])
                .unwrap()
                .stdout,
            remote_before
        );
        fs::remove_file(a.join("MEMORY.md")).unwrap();
        fs::write(a.join("SOUL.md"), "conflict a\n").unwrap();
        f.sync(&a);
        fs::write(b.join("SOUL.md"), "conflict b\n").unwrap();
        assert!(matches!(
            sync_bots_repo(&b, &f.url, true, None),
            Err(BotSyncError::Conflict(_))
        ));
        assert!(!b.join(".git/rebase-merge").exists());
        assert!(!b.join(".git/rebase-apply").exists());
    }
    #[test]
    fn pull_only_leaves_local_changes_uncommitted() {
        let f = Fixture::new();
        let a = f.clone_to("a");
        fs::write(a.join("SOUL.md"), "initial").unwrap();
        f.sync(&a);
        let b = f.clone_to("b");
        fs::write(a.join("remote.md"), "remote").unwrap();
        f.sync(&a);
        fs::write(b.join("local.md"), "local").unwrap();
        let result = sync_bots_repo(&b, &f.url, false, None).unwrap();
        assert!(result.pulled && !result.committed && !result.pushed);
        assert!(b.join("remote.md").exists());
        assert!(
            String::from_utf8_lossy(&run(&b, &["status", "--porcelain"]).unwrap().stdout)
                .contains("local.md")
        );
    }

    #[test]
    fn schedules_json_predicate_and_gitignore_matching() {
        assert!(is_bot_schedules_json("bot/schedules.json"));
        assert!(is_bot_schedules_json("bot-1/schedules.json"));
        for path in [
            "schedules.json",
            "/schedules.json",
            "bot/schedules.json/",
            "bot/schedules.json/notes",
            "bot/memory/schedules.json",
            "bot/my-schedules.json",
            "bot/SCHEDULES.json",
        ] {
            assert!(!is_bot_schedules_json(path), "{path}");
        }
        assert!(!crate::maintenance::transient("bot/schedules.json"));
        assert!(local_only_sync_path("bot/schedules.json"));

        let f = Fixture::new();
        let root = f.clone_to("ignore-check");
        checked(
            &root,
            "ignored",
            &["check-ignore", "--no-index", "bot/schedules.json"],
        )
        .unwrap();
        for file in [
            "bot/schedules.json/notes",
            "bot/memory/schedules.json",
            "bot/my-schedules.json",
        ] {
            assert_eq!(
                run(&root, &["check-ignore", "--no-index", file])
                    .unwrap()
                    .status
                    .code(),
                Some(1),
                "{file}"
            );
        }
    }

    #[test]
    fn schedules_json_not_synced_not_retained_and_maintenance_safe() {
        let f = Fixture::new();
        let a = f.clone_to("a");
        let bot_dir = a.join("bot");
        fs::create_dir_all(&bot_dir).unwrap();
        let sched = bot_dir.join("schedules.json");
        let secret_sched = r#"[{"id":"s1","prompt":"token sk-abcdefghijklmnopqrstuvwxyz0123456789"}]"#;
        fs::write(&sched, secret_sched).unwrap();
        fs::write(bot_dir.join("SOUL.md"), "soul-v1\n").unwrap();

        let policy = crate::maintenance::Policy {
            days: [1, 1, 1],
            ..crate::maintenance::Policy::default()
        };
        assert!(crate::maintenance::preview(&bot_dir, "bot", &policy, &[]).is_empty());

        let outcome = f.sync(&a);
        assert!(outcome.committed && outcome.pushed);
        assert!(!outcome.message.contains("保留"));
        assert!(
            checked(&a, "ls", &["ls-files", "bot/schedules.json"])
                .unwrap()
                .stdout
                .is_empty()
        );
        assert_eq!(fs::read_to_string(&sched).unwrap(), secret_sched);

        let b = f.clone_to("b");
        assert!(!b.join("bot/schedules.json").exists());
        assert_eq!(
            fs::read_to_string(b.join("bot/SOUL.md"))
                .unwrap()
                .replace("\r\n", "\n"),
            "soul-v1\n"
        );
    }

    #[test]
    fn schedules_json_migration_untracks_and_preserves_all_devices() {
        let f = Fixture::new();
        let a = f.clone_to("a");
        let sched_rel = "bot-1/schedules.json";
        fs::create_dir_all(a.join("bot-1")).unwrap();
        let old_content = r#"[{"id":"legacy","prompt":"sk-abcdefghijklmnopqrstuvwxyz0123456789"}]"#;
        fs::write(a.join(sched_rel), old_content).unwrap();
        fs::write(a.join("bot-1/SOUL.md"), "initial\n").unwrap();
        // Simulate legacy repo where schedules.json was tracked and .gitignore lacked the rule.
        fs::write(a.join(".gitignore"), "# custom\n").unwrap();
        checked(&a, "add", &["add", "-f", "bot-1", ".gitignore"]).unwrap();
        checked(&a, "commit", &["commit", "-m", "legacy tracked schedules"]).unwrap();
        checked(&a, "push", &["push", "origin", "HEAD"]).unwrap();

        let b = f.clone_to("b");
        let c = f.clone_to("c");
        let c_modified = r#"[{"id":"c-local","prompt":"device-c-only"}]"#;
        fs::write(c.join(sched_rel), c_modified).unwrap();

        // Scenario A: auto_push=true untracks remote and preserves local copy (even with secret-like text).
        let out_a = f.sync(&a);
        assert!(out_a.committed && out_a.pushed);
        assert!(!out_a.message.contains("保留"));
        assert!(
            checked(&a, "ls", &["ls-files", sched_rel])
                .unwrap()
                .stdout
                .is_empty()
        );
        assert_eq!(fs::read_to_string(a.join(sched_rel)).unwrap(), old_content);
        let a_rules = fs::read_to_string(a.join(".gitignore")).unwrap();
        assert!(a_rules.contains("# custom"));
        assert!(a_rules.contains("/*/schedules.json\n!/*/schedules.json/\n"));

        // Verify remote no longer tracks schedules.json.
        let remote_check = f.clone_to("verify-remote");
        assert!(!remote_check.join(sched_rel).exists());
        assert!(
            checked(&remote_check, "ls", &["ls-files", sched_rel])
                .unwrap()
                .stdout
                .is_empty()
        );

        // Scenario B: auto_push=false pulls untrack commit and preserves local copy.
        let out_b = sync_bots_repo(&b, &f.url, false, None).unwrap();
        assert!(out_b.pulled && !out_b.committed && !out_b.pushed);
        assert!(
            checked(&b, "ls", &["ls-files", sched_rel])
                .unwrap()
                .stdout
                .is_empty()
        );
        assert_eq!(fs::read_to_string(b.join(sched_rel)).unwrap(), old_content);

        // Scenario C: auto_push=true with local edits on previously tracked schedules.json syncs cleanly.
        let out_c = f.sync(&c);
        assert!(out_c.pulled);
        assert!(!out_c.message.contains("保留"));
        assert!(
            checked(&c, "ls", &["ls-files", sched_rel])
                .unwrap()
                .stdout
                .is_empty()
        );
        assert_eq!(fs::read_to_string(c.join(sched_rel)).unwrap(), c_modified);
        // Second sync on C should be a clean no-op without conflicts.
        let out_c2 = f.sync(&c);
        assert!(out_c2.pulled && !out_c2.committed && !out_c2.pushed);
        assert_eq!(fs::read_to_string(c.join(sched_rel)).unwrap(), c_modified);
    }

    #[test]
    fn schedules_json_migration_auto_push_unmodified_and_with_other_edit() {
        let f = Fixture::new();
        let a = f.clone_to("a");
        let sched_rel = "bot-1/schedules.json";
        fs::create_dir_all(a.join("bot-1")).unwrap();
        fs::write(a.join(sched_rel), "old-sched\n").unwrap();
        fs::write(a.join("bot-1/SOUL.md"), "initial\n").unwrap();
        fs::write(a.join(".gitignore"), "# custom\n").unwrap();
        checked(&a, "add", &["add", "-f", "bot-1", ".gitignore"]).unwrap();
        checked(&a, "commit", &["commit", "-m", "legacy"]).unwrap();
        checked(&a, "push", &["push", "origin", "HEAD"]).unwrap();

        let d = f.clone_to("d");
        f.sync(&a);

        // D is auto_push=true, has unmodified tracked schedules.json plus a normal SOUL.md edit.
        fs::write(d.join("bot-1/SOUL.md"), "from-d\n").unwrap();
        let out_d = f.sync(&d);
        assert!(out_d.pulled && out_d.committed && out_d.pushed);
        assert!(
            checked(&d, "ls", &["ls-files", sched_rel])
                .unwrap()
                .stdout
                .is_empty()
        );
        assert_eq!(fs::read_to_string(d.join(sched_rel)).unwrap(), "old-sched\n");
        let out_a = f.sync(&a);
        assert!(out_a.pulled);
        assert_eq!(
            fs::read_to_string(a.join("bot-1/SOUL.md"))
                .unwrap()
                .replace("\r\n", "\n"),
            "from-d\n"
        );
        assert!(
            checked(&a, "ls", &["ls-files", sched_rel])
                .unwrap()
                .stdout
                .is_empty()
        );
    }
}
