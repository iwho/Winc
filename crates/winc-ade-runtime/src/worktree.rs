//! Worktree 生命周期与只读 Diff 审阅封装。
//!
//! 列表、路径推导、移除前检查、被忽略文件复制和文件级变更汇总直接复用
//! `winc_editor::git`；`add` / `remove` 与单文件只读 unified diff 在本模块内
//! 通过受限的 `git` 子进程完成，保持零跨 crate 修改。

use std::path::{Path, PathBuf};
use std::process::Command;

use winc_editor::git::{Change, Git, Head, Worktree, worktree_dir};
use winc_editor::shell::{Cancel, Shell};

use crate::types::{
    DiffChange, DiffFileSummary, DiffReport, FileDiff, MAX_DIFF_BYTES, WorktreeCheckSummary,
    WorktreeRecord,
};

/// 直接调用 Git 时也要和编辑器的后台命令一样，避免 Windows 弹出控制台。
fn git_command(root: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(root);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    command
}

/// 构造默认 `Shell` 与 `Git` 句柄。
fn locate_git() -> Result<Git, String> {
    let shell = Shell::default();
    Git::find(&shell).map_err(|err| format!("未找到可用的 git：{err:?}"))
}

/// 将 `winc_editor::git::Worktree` 映射为运行时快照记录。
fn map_worktree(wt: Worktree) -> WorktreeRecord {
    let branch = match wt.head {
        Some(Head::Branch(name)) => Some(name),
        _ => None,
    };
    WorktreeRecord {
        path: wt.path,
        branch,
        oid: wt.oid,
        locked: wt.locked,
        prunable: wt.prunable,
    }
}

/// 如果 `path` 是某个 Git 仓库的附属工作树，返回该仓库的主工作树路径；否则原样返回 `path`。
#[must_use]
pub fn resolve_repo_root(path: &Path) -> PathBuf {
    let Ok(git) = locate_git() else {
        return path.to_path_buf();
    };
    let cancel = Cancel::default();
    let Ok(list) = git.worktrees(path, &cancel) else {
        return path.to_path_buf();
    };
    // `git worktree list --porcelain` 第一条总是主工作树。
    list.into_iter()
        .next()
        .map_or_else(|| path.to_path_buf(), |main| main.path)
}

/// 列出仓库下的全部工作树。
///
/// # Errors
///
/// 未找到 `git` 或 `git worktree list` 执行失败时返回错误说明。
pub fn list_worktrees(repo: &Path) -> Result<Vec<WorktreeRecord>, String> {
    let git = locate_git()?;
    let cancel = Cancel::default();
    let list = git.worktrees(repo, &cancel)?;
    Ok(list.into_iter().map(map_worktree).collect())
}

/// 检查指定工作树在移除前是否存在未提交改动或未合并分支。
///
/// # Errors
///
/// 未找到 `git`、目标工作树不存在或检查失败时返回错误说明。
pub fn check_worktree(repo: &Path, path: &Path) -> Result<WorktreeCheckSummary, String> {
    let git = locate_git()?;
    let cancel = Cancel::default();
    let list = git.worktrees(repo, &cancel)?;
    let target = list
        .into_iter()
        .find(|wt| paths_match(&wt.path, path))
        .ok_or_else(|| format!("未找到工作树：{}", path.display()))?;
    let check = git.check_worktree(repo, &target, &cancel)?;
    Ok(WorktreeCheckSummary {
        changed: check.changed,
        untracked: check.untracked,
        merged: check.merged,
        unreachable: check.unreachable,
    })
}

/// 创建新的 Worktree（新建分支或检出已有分支），并可选复制匹配的被忽略文件。
///
/// # Errors
///
/// 参数无效、`git worktree add` 失败或复制忽略文件失败时返回错误说明。
pub fn create_worktree(
    repo: &Path,
    branch: &str,
    base_ref: Option<&str>,
    create_branch: bool,
    root_override: Option<&str>,
    copy_ignored: &[String],
) -> Result<WorktreeRecord, String> {
    let branch = branch.trim();
    if branch.is_empty() {
        return Err("分支名不能为空".to_owned());
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let target = worktree_dir(repo, root_override, home.as_deref(), branch);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("创建 worktree 父目录 {} 失败：{err}", parent.display()))?;
    }

    let mut cmd = git_command(repo);
    cmd.args(["worktree", "add"]);
    if create_branch {
        cmd.args(["-b", branch]);
        cmd.arg(&target);
        if let Some(base) = base_ref.map(str::trim).filter(|s| !s.is_empty()) {
            cmd.arg(base);
        }
    } else {
        cmd.arg(&target).arg(branch);
    }

    let output = cmd
        .output()
        .map_err(|err| format!("启动 git worktree add 失败：{err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("git worktree add 失败（退出码 {:?}）", output.status.code())
        } else {
            stderr
        });
    }

    let git = locate_git()?;
    let cancel = Cancel::default();
    if !copy_ignored.is_empty() {
        git.copy_ignored(repo, &target, copy_ignored, &cancel)?;
    }

    let created = git
        .worktrees(repo, &cancel)?
        .into_iter()
        .find(|wt| paths_match(&wt.path, &target))
        .map(map_worktree)
        .unwrap_or(WorktreeRecord {
            path: target,
            branch: Some(branch.to_owned()),
            oid: None,
            locked: false,
            prunable: false,
        });
    Ok(created)
}

/// 移除指定 Worktree。
///
/// # Errors
///
/// `git worktree remove` 失败时返回 stderr 原因说明。
pub fn remove_worktree(repo: &Path, path: &Path, force: bool) -> Result<(), String> {
    let mut cmd = git_command(repo);
    cmd.args(["worktree", "remove"]);
    if force {
        cmd.arg("--force");
    }
    cmd.arg(path);
    let output = cmd
        .output()
        .map_err(|err| format!("启动 git worktree remove 失败：{err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!(
                "git worktree remove 失败（退出码 {:?}）",
                output.status.code()
            )
        } else {
            stderr
        });
    }
    Ok(())
}

/// 拉取工作树相对于基准版本（默认 `HEAD`）的文件级变更汇总。
///
/// # Errors
///
/// 未找到 `git` 或 `git diff` 失败时返回错误说明。
pub fn list_diff_files(root: &Path, base_ref: Option<&str>) -> Result<DiffReport, String> {
    let git = locate_git()?;
    let cancel = Cancel::default();
    let rev = normalize_base_ref(base_ref);
    let raw = git.worktree_diff_files(root, &rev, &cancel)?;
    let files = raw
        .into_iter()
        .map(|entry| {
            let rel = relativize(root, &entry.path);
            let from = entry.from.as_deref().map(|p| relativize(root, p));
            let (added, removed) = match entry.lines {
                Some((a, r)) => (Some(a), Some(r)),
                None => (None, None),
            };
            DiffFileSummary {
                path: rel,
                full_path: entry.path,
                from,
                change: map_change(entry.change),
                added,
                removed,
            }
        })
        .collect();
    Ok(DiffReport {
        root: root.to_path_buf(),
        base_ref: rev,
        files,
    })
}

/// 拉取单个文件相对于基准版本（默认 `HEAD`）的只读 unified diff 文本。
///
/// 超过 [`MAX_DIFF_BYTES`] 时在 UTF-8 字符边界处截断并标记 `truncated = true`。
///
/// # Errors
///
/// `git diff` 启动或执行失败时返回错误说明。
pub fn file_diff(root: &Path, path: &Path, base_ref: Option<&str>) -> Result<FileDiff, String> {
    let rev = normalize_base_ref(base_ref);
    let full_path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let arg_path = full_path
        .strip_prefix(root)
        .map_or_else(|_| path.to_path_buf(), Path::to_path_buf);

    let output = git_command(root)
        .args([
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--end-of-options",
            &rev,
            "--",
        ])
        .arg(&arg_path)
        .output()
        .map_err(|err| format!("启动 git diff 失败：{err}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("git diff 失败（退出码 {:?}）", output.status.code())
        } else {
            stderr
        });
    }

    let raw = String::from_utf8_lossy(&output.stdout);
    let (patch, truncated) = truncate_utf8(&raw, MAX_DIFF_BYTES);
    Ok(FileDiff {
        root: root.to_path_buf(),
        base_ref: rev,
        path: full_path,
        patch,
        truncated,
    })
}

fn normalize_base_ref(base_ref: Option<&str>) -> String {
    base_ref
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("HEAD")
        .to_owned()
}

fn map_change(change: Change) -> DiffChange {
    match change {
        Change::Added => DiffChange::Added,
        Change::Modified => DiffChange::Modified,
        Change::Deleted => DiffChange::Deleted,
        Change::Renamed => DiffChange::Renamed,
        Change::Untracked => DiffChange::Untracked,
        Change::Conflicted => DiffChange::Conflicted,
    }
}

fn relativize(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn paths_match(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (
        winc_config::files::canonicalize(a),
        winc_config::files::canonicalize(b),
    ) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_repo(name: &str) -> PathBuf {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "winc-ade-wt-test-{}-{seq}-{name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .output()
                .expect("git must be installed for worktree tests");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init"]);
        std::fs::write(dir.join("hello.txt"), "line1\nline2\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "init"]);
        dir
    }

    #[test]
    fn external_worktree_removal_refreshes_even_with_leftover_directory() {
        use crate::{
            DefaultProviderFactory, InProcessTransport, RuntimeCommand, RuntimeConfig,
            RuntimeTransport,
        };
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        let repo = temp_repo("external-remove");
        let parent = repo.with_extension("trees");
        let created = create_worktree(
            &repo,
            "external",
            None,
            true,
            Some(&parent.to_string_lossy()),
            &[],
        )
        .unwrap();
        let mut runtime = InProcessTransport::start(
            RuntimeConfig::default(),
            Arc::new(DefaultProviderFactory),
            || {},
        );
        runtime
            .send(RuntimeCommand::ListWorktrees { repo: repo.clone() })
            .unwrap();
        let wait_for = |present: bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !runtime.snapshot().worktrees.get(&repo).is_some_and(|list| {
                list.iter().any(|w| paths_match(&w.path, &created.path)) == present
            }) {
                assert!(
                    Instant::now() < deadline,
                    "worktree presence did not become {present}"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        wait_for(true);
        remove_worktree(&repo, &created.path, false).unwrap();
        std::fs::create_dir_all(&created.path).unwrap();
        wait_for(false);
        runtime.shutdown();
        let _ = std::fs::remove_dir_all(parent);
        let _ = std::fs::remove_dir_all(repo);
    }

    #[test]
    fn creates_lists_checks_and_removes_worktree() {
        let repo = temp_repo("lifecycle");
        let wt_parent = repo.parent().unwrap().join(format!(
            "{}-trees",
            repo.file_name().unwrap().to_string_lossy()
        ));
        let wt_root_str = wt_parent.to_string_lossy().into_owned();

        let created = create_worktree(&repo, "feat-ade", None, true, Some(&wt_root_str), &[])
            .expect("create_worktree should succeed");
        assert_eq!(created.branch.as_deref(), Some("feat-ade"));
        assert!(created.path.exists());

        let list = list_worktrees(&repo).expect("list_worktrees should succeed");
        assert!(list.iter().any(|w| paths_match(&w.path, &created.path)));

        let check = check_worktree(&repo, &created.path).expect("check_worktree should succeed");
        assert_eq!(check.changed, 0);
        assert_eq!(check.untracked, 0);

        remove_worktree(&repo, &created.path, false).expect("remove_worktree should succeed");
        assert!(!created.path.exists());

        let _ = std::fs::remove_dir_all(&wt_parent);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn lists_diff_files_and_loads_single_file_patch() {
        let repo = temp_repo("diff");
        std::fs::write(repo.join("hello.txt"), "line1\nline2-edited\nline3\n").unwrap();

        let report = list_diff_files(&repo, None).expect("list_diff_files should succeed");
        assert_eq!(report.base_ref, "HEAD");
        assert_eq!(report.files.len(), 1);
        assert_eq!(report.files[0].path, "hello.txt");
        assert_eq!(report.files[0].change, DiffChange::Modified);
        assert_eq!(report.files[0].added, Some(2));
        assert_eq!(report.files[0].removed, Some(1));

        let patch =
            file_diff(&repo, Path::new("hello.txt"), None).expect("file_diff should succeed");
        assert!(!patch.truncated);
        assert!(patch.patch.contains("-line2"));
        assert!(patch.patch.contains("+line2-edited"));
        assert!(patch.patch.contains("+line3"));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn truncate_utf8_respects_char_boundary() {
        let (out, truncated) = truncate_utf8("你好世界", 5);
        assert!(truncated);
        assert_eq!(out, "你");
    }
}
