use super::*;

/// 存储在工作树私有 Git 目录中的来源记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeOrigin {
    /// 创建时的本地分支名。
    pub branch: String,
    /// 起点提交。
    pub oid: String,
    /// 创建时的来源工作区路径。
    pub path: PathBuf,
    /// 实验分支名，用于识别后来换签分支的工作树。
    pub experiment: String,
}

impl WorktreeOrigin {
    pub(super) fn read(root: &Path) -> Option<Self> {
        if winc_backend::is_remote(root) {
            return None;
        }
        let path = git_dir(root)?.join("winc-origin");
        let metadata = winc_backend::fs::symlink_metadata(&path).ok()?;
        if !metadata.is_file() || metadata.len > 16384 {
            return None;
        }
        let data = winc_backend::fs::read_to_string(path).ok()?;
        let mut parts = data.splitn(4, '\0');
        let origin = Self {
            branch: parts.next()?.into(),
            oid: parts.next()?.into(),
            experiment: parts.next()?.into(),
            path: parts.next()?.into(),
        };
        (is_commit_hash(&origin.oid) && !origin.branch.is_empty()).then_some(origin)
    }

    fn save(&self, root: &Path) -> Result<(), String> {
        let dir = git_dir(root).ok_or_else(|| root.display().to_string())?;
        let data = format!(
            "{}\0{}\0{}\0{}",
            self.branch,
            self.oid,
            self.experiment,
            self.path.display()
        );
        winc_backend::fs::create_new(dir.join("winc-origin"), data.as_bytes())
            .map_err(|e| e.to_string())
    }
}

impl Git {
    fn experiment_query(&self, root: &Path, args: &[&str]) -> Result<String, String> {
        let mut command = self.command(root);
        command.args(args);
        let data = self.run(&mut command, STATUS_TIMEOUT, &Cancel::default())?;
        Ok(String::from_utf8_lossy(&data).trim_end().to_owned())
    }

    /// 创建时固定起点，记录直接来源；游离提交或远端工作树不推断来源。
    ///
    /// # Errors
    /// Git 操作、权限检查或文件访问失败时返回原因。
    pub fn create_experiment(
        &self,
        root: &Path,
        dir: &Path,
        name: &str,
        base: Option<&str>,
    ) -> Result<String, String> {
        self.require_trust(root)?;
        let target = crate::host::arg(root, dir);
        let start = base.unwrap_or("HEAD");
        let mut args = vec!["worktree", "add", "-b", name, "--end-of-options", &target];
        if winc_backend::is_remote(root) {
            args.extend(base);
            return self.operate(root, &args);
        }
        let branch = self.experiment_query(
            root,
            &[
                "rev-parse",
                "--symbolic-full-name",
                "--verify",
                "--end-of-options",
                start,
            ],
        )?;
        let local = branch.strip_prefix("refs/heads/");
        let oid = self.experiment_query(
            root,
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                local.map_or(start, |_| &branch),
            ],
        )?;
        args.push(&oid);
        let summary = self.operate(root, &args)?;
        if let Some(source) = local {
            let path = self
                .worktrees(root, &Cancel::default())?
                .into_iter()
                .find(|w| w.branch() == Some(source))
                .map(|w| w.path)
                .unwrap_or_else(|| root.to_owned());
            WorktreeOrigin {
                branch: source.into(),
                oid,
                path,
                experiment: name.into(),
            }
            .save(dir)?;
        }
        Ok(summary)
    }

    /// 返回目标没有的提交数和建议提交信息。
    ///
    /// # Errors
    /// Git 操作、权限检查或文件访问失败时返回原因。
    pub fn experiment_summary(
        &self,
        root: &Path,
        base: &str,
        tip: &str,
    ) -> Result<(String, String), String> {
        let range = format!("{base}..{tip}");
        let count = self.experiment_query(root, &["rev-list", "--count", &range, "--"])?;
        let log = self.experiment_query(
            root,
            &["log", "-100", "--reverse", "--format=%s", &range, "--"],
        )?;
        let mut lines = log.lines().filter(|l| !l.trim().is_empty());
        let mut message = lines.next().unwrap_or_default().to_owned();
        for line in lines {
            if message.len() > 8192 {
                break;
            }
            message.push_str("\n\n");
            message.push_str(line);
        }
        Ok((count, message))
    }

    /// 在干净的目标工作树准备合并，将提交和冲突处理留给用户。
    ///
    /// # Errors
    /// Git 操作、权限检查或文件访问失败时返回原因。
    pub fn prepare_experiment(
        &self,
        root: &Path,
        target: &str,
        base: &str,
        tip: &str,
        squash: bool,
    ) -> Result<(), String> {
        self.require_trust(root)?;
        let cancel = Cancel::default();
        if self.current_branch(root, &cancel).as_deref() != Some(target)
            || self.experiment_query(root, &["rev-parse", "HEAD"])? != base
            || self.status(root, &cancel)?.operation.is_some()
            || !self
                .experiment_query(
                    root,
                    &[
                        "status",
                        "--porcelain",
                        "--untracked-files=normal",
                        "--ignore-submodules=none",
                    ],
                )?
                .is_empty()
        {
            return Err(winc_i18n::t!("git-experiment-dirty").into());
        }
        let mode = if squash { "--squash" } else { "--no-ff" };
        let result = self.operate(
            root,
            &[
                "merge",
                "--no-commit",
                "--no-autostash",
                "--no-overwrite-ignore",
                mode,
                "--",
                tip,
            ],
        );
        if let Err(error) = result
            && !self
                .status(root, &cancel)?
                .entries
                .iter()
                .any(|entry| entry.conflicted())
        {
            return Err(error);
        }
        Ok(())
    }

    /// 合回前的索引树，用于判断提交前是否又有人修改了合并内容。
    ///
    /// # Errors
    /// Git 操作、权限检查或文件访问失败时返回原因。
    pub fn experiment_tree(&self, root: &Path) -> Result<String, String> {
        self.require_trust(root)?;
        self.experiment_query(root, &["write-tree"])
    }

    /// 只清理实际提交了预览内容的工作树。短提交号来自提交面板。
    pub fn experiment_committed(&self, root: &Path, oid: &str, base: &str, tree: &str) -> bool {
        let Ok(head) = self.experiment_query(root, &["log", "-1", "--format=%H %P %T"]) else {
            return false;
        };
        let parts = head.split_whitespace().collect::<Vec<_>>();
        parts.len() >= 3
            && !oid.is_empty()
            && parts[0].starts_with(oid)
            && parts[1] == base
            && parts.last() == Some(&tree)
    }

    /// Squash 不产生 `MERGE_HEAD`。只撤销仍在当前分支原提交上的本次暂存。
    ///
    /// # Errors
    /// Git 操作、权限检查或文件访问失败时返回原因。
    pub fn abort_experiment(
        &self,
        root: &Path,
        branch: &str,
        base: &str,
    ) -> Result<String, String> {
        let status = self.status(root, &Cancel::default())?;
        if status.oid.as_deref() != Some(base)
            || status.operation.is_some()
            || self.current_branch(root, &Cancel::default()).as_deref() != Some(branch)
            || !git_dir(root).is_some_and(|dir| winc_backend::fs::is_file(dir.join("SQUASH_MSG")))
        {
            return Err(winc_i18n::t!("git-experiment-changed").into());
        }
        self.operate(root, &["reset", "--merge", "HEAD"])
    }
}
