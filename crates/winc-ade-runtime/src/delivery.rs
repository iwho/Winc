//! Local desktop delivery with separate passive and interactive validation.
mod policy;
use crate::{BotItemKind, BotItemRecord, BotItemVerdict, DispatchRecord};
pub use policy::ReviewedBase;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
#[derive(Clone, Debug, Serialize, Deserialize)]
/// 独立审查结论。
pub struct Review {
    /// 验证的完整提交。
    pub sha: String,
    /// 风险分级。
    pub risk: String,
    /// 测试结果。
    pub tests: bool,
    /// 编译结果。
    pub build: bool,
    /// 审查证据。
    pub evidence: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
/// 不可变交付提案。
pub struct Ticket {
    /// 派工仓库。
    pub repo: PathBuf,
    /// 源分支。
    pub source: String,
    /// 目标分支。
    pub target: String,
    /// 关联审查单。
    pub review: String,
    /// 审查证据。
    pub proof: Review,
}
impl Ticket {
    /// 读取合入任务。
    pub fn read(i: &BotItemRecord) -> Option<Self> {
        if i.kind != BotItemKind::Merge {
            return None;
        }
        serde_json::from_str(&i.note).ok()
    }
    /// 仓库、源、目标和提交构成唯一键。
    pub fn key(&self) -> (&Path, &str, &str, &str) {
        (&self.repo, &self.source, &self.target, &self.proof.sha)
    }
}
pub(crate) fn candidate(i: &BotItemRecord, ds: &[DispatchRecord]) -> Option<(Ticket, String)> {
    let own = i.from_bot == i.to_bot;
    if i.status != crate::BotItemStatus::Done
        || i.kind
            != (if own {
                BotItemKind::Task
            } else {
                BotItemKind::Review
            })
        || i.verdict != Some(BotItemVerdict::Pass)
        || i.from_bot.trim().is_empty()
        || i.to_bot.trim().is_empty()
    {
        return None;
    }
    let proof: Review = serde_json::from_str(&i.note).ok()?;
    if !matches!(proof.risk.as_str(), "low" | "medium" | "high" | "unknown")
        || (own && proof.risk != "low")
        || !proof.tests
        || !proof.build
        || proof.evidence.trim().is_empty()
        || !matches!(proof.sha.len(), 40 | 64)
        || !proof.sha.bytes().all(|x| x.is_ascii_hexdigit())
    {
        return None;
    }
    let d = ds.iter().find(|d| {
        d.status == crate::DispatchStatus::Completed
            && Some(&d.worktree) == i.worktree.as_ref()
            && Some(&d.branch) == i.branch.as_ref()
            && d.from_bot.as_ref() == Some(&i.from_bot)
    })?;
    let t = Ticket {
        repo: d.repo.clone(),
        source: d.branch.clone(),
        target: d.base_ref.clone()?,
        review: i.id.clone(),
        proof,
    };
    let body = serde_json::to_string(&t).ok()?;
    Some((t, body))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
/// 自动合入、自动推送、复测、外部识别、角标。
pub struct Settings(pub [bool; 5]);
impl Default for Settings {
    fn default() -> Self {
        Self([true, false, true, true, true])
    }
}
#[derive(Default, Clone, Debug, Serialize, Deserialize)]
/// 独立交付阶段。
pub struct Progress {
    /// 合入完成。
    pub merged: bool,
    /// 复测通过。
    pub tested: bool,
    /// 已推送。
    pub pushed: bool,
    /// 最近错误。
    pub error: String,
}
fn run(path: &Path, exe: &str, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new(exe);
    if exe == "git" {
        if !matches!(args.first(), Some(&"push" | &"merge")) {
            command.args(["-c", "core.hooksPath=/dev/null"]);
        }
        command.args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "submodule.recurse=false",
            "--no-replace-objects",
        ]);
        if crate::is_online_git_args(args) {
            crate::apply_git_proxy_if_remote(&mut command, path, None)?;
        }
    }
    let o = command
        .args(args)
        .current_dir(path)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(format!("{exe} {} {}", args[0], o.status));
    }
    let output = String::from_utf8(o.stdout).map_err(|e| e.to_string())?;
    Ok(output.trim_end_matches(['\r', '\n']).to_owned())
}
impl Ticket {
    /// 从只读快照重建提案。回执本身没有授权能力。
    pub fn binding(
        &self,
        item: &BotItemRecord,
        snapshot: &crate::RuntimeSnapshot,
    ) -> Option<String> {
        let review = snapshot.items.iter().find(|r| r.id == self.review)?;
        let (expected, body) = candidate(review, &snapshot.dispatches)?;
        let d = snapshot
            .dispatches
            .iter()
            .find(|d| Some(&d.worktree) == review.worktree.as_ref())?;
        if item.kind != BotItemKind::Merge
            || item.status != crate::BotItemStatus::Open
            || d.id.trim().is_empty()
            || d.session_id.trim().is_empty()
            || d.status != crate::DispatchStatus::Completed
            || d.repo != expected.repo
            || d.branch != expected.source
            || d.base_ref.as_ref() != Some(&expected.target)
            || d.from_bot.as_ref() != Some(&review.from_bot)
            || item.from_bot != review.from_bot
            || item.to_bot != review.to_bot
            || item.worktree != review.worktree
            || item.branch != review.branch
            || item.note != body
            || self.key() != expected.key()
        {
            return None;
        }
        serde_json::to_string(&(
            &d.id,
            &d.session_id,
            d.updated_at,
            &d.worktree,
            &item.id,
            item.version,
            &item.from_bot,
            &item.to_bot,
            review.version,
            body,
        ))
        .ok()
    }

    /// 桌面显式许可后，在派工工作树实际验证；验证前后均检查版本。
    ///
    /// # Errors
    ///
    /// 工作树缺失、分支或仓库状态不匹配，或 `cargo check`/`test` 失败时返回错误原因。
    pub fn validate_source(&self, wt: &Path, independent: bool) -> Result<(), String> {
        let verify = || -> Result<(), String> {
            if !wt.exists() {
                return Err(format!(
                    "派工工作树不存在（可能已删除）：{}。若提交已合入，请点「关闭/归档」。",
                    wt.display()
                ));
            }
            self.check()?;
            let git = |args: &[&str]| run(wt, "git", args);
            let common = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
            if git(&common)? != self.git(&common)?
                || git(&["rev-parse", "--show-toplevel"])?
                    != winc_config::files::canonicalize(wt)
                        .map_err(|e| e.to_string())?
                        .to_string_lossy()
                || git(&["symbolic-ref", "HEAD"])? != format!("refs/heads/{}", self.source)
                || git(&["rev-parse", "HEAD"])? != self.proof.sha
                || !git(&["status", "--porcelain"])?.is_empty()
            {
                return Err("派工工作树或提交变化".into());
            }
            if !independent
                && self.git(&["rev-parse", "HEAD"])? != self.proof.sha
                && !self.automatic(&Settings::default())?
            {
                return Err("超出自审范围，需要独立审查".into());
            }
            Ok(())
        };
        verify()?;
        run(wt, "cargo", &["check", "--all-targets", "--locked"])?;
        verify()?;
        run(wt, "cargo", &["test", "--locked"])?;
        verify()
    }
    /// 只读核对提交是否已包含在目标分支或当前仓库 HEAD 中（不要求工作树存在或工作区干净）。
    pub fn check_ancestor_readonly(&self) -> Option<String> {
        if !self.repo.exists()
            || !matches!(self.proof.sha.len(), 40 | 64)
            || !self.proof.sha.bytes().all(|x| x.is_ascii_hexdigit())
        {
            return None;
        }
        let sha = self.proof.sha.as_str();
        if !self.target.starts_with('-') {
            let target_ref = format!("refs/heads/{}", self.target);
            if self
                .git(&["merge-base", "--is-ancestor", sha, &target_ref])
                .is_ok()
            {
                return Some(self.target.clone());
            }
        }
        if self
            .git(&["merge-base", "--is-ancestor", sha, "HEAD"])
            .is_ok()
        {
            let head_branch = self
                .git(&["symbolic-ref", "--short", "HEAD"])
                .unwrap_or_else(|_| "HEAD".into());
            return Some(head_branch);
        }
        None
    }
    /// 核对外部合入和远端状态。
    ///
    /// # Errors
    ///
    /// 提案校验失败或 Git 状态读取失败时返回错误原因。
    pub fn reconcile(&self, p: &mut Progress) -> Result<(), String> {
        self.check()?;
        let sha = self.proof.sha.as_str();
        if self
            .git(&["merge-base", "--is-ancestor", sha, "HEAD"])
            .is_ok()
        {
            p.merged = true;
            let dst = format!("refs/heads/{}", self.target);
            if self
                .git(&["ls-remote", "--heads", "origin", &dst])
                .is_ok_and(|v| v.split_whitespace().next() == Some(sha))
            {
                p.pushed = true;
            }
        }
        Ok(())
    }
    /// Restrict automatic delivery to small, explicitly low-risk changes.
    ///
    /// # Errors
    ///
    /// Fails when inspecting the diff or repository state returns a Git error.
    pub fn automatic(&self, settings: &Settings) -> Result<bool, String> {
        if !settings.0[0] || self.proof.risk != "low" {
            return Ok(false);
        }
        self.check()?;
        self.git(&["merge-base", "--is-ancestor", "HEAD", &self.proof.sha])?;
        self.passive_diff("HEAD", false)
    }

    fn passive_diff(&self, base: &str, reviewed: bool) -> Result<bool, String> {
        let raw = self.git(&[
            "diff",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "-z",
            base,
            &self.proof.sha,
            "--",
        ])?;
        let mut fields = raw.split_terminator('\0');
        let mut count = 0;
        let mut budget = 60;
        while let Some(meta) = fields.next() {
            let Some(name) = fields.next() else {
                return Ok(false);
            };
            count += 1;
            if count > 8
                || !(meta.starts_with(":000000 100644 ") && meta.ends_with(" A")
                    || meta.starts_with(":100644 100644 ") && meta.ends_with(" M"))
                || (reviewed && count > 3)
                || name.split('/').any(|part| {
                    part.starts_with('.')
                        || !part
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                })
            {
                return Ok(false);
            }
            let oid = meta.split_whitespace().nth(3).ok_or("缺少文件对象")?;
            if self
                .git(&["cat-file", "-s", oid])?
                .parse::<usize>()
                .unwrap_or(usize::MAX)
                > 262144
                || self.git(&["cat-file", "blob", oid])?.contains('\0')
            {
                return Ok(false);
            }
            if name != "README.md" && !(name.starts_with("docs/") && name.ends_with(".md")) {
                let patch = self.git(&[
                    "diff",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--unified=0",
                    "--inter-hunk-context=0",
                    base,
                    &self.proof.sha,
                    "--",
                    name,
                ])?;
                if !policy::allowed(name, &patch, reviewed, &mut budget) {
                    return Ok(false);
                }
            }
        }
        Ok(count > 0)
    }

    /// 已登记且绑定架构师的项目使用本地静态验收，禁止运行项目命令。
    ///
    /// # Errors
    ///
    /// 锁获取失败、基准提交变化、工作树未登记或校验/合入失败时返回错误原因。
    pub fn deliver_passive(
        &self,
        wt: &Path,
        ledger: &mut Ledger,
        path: &Path,
        id: &str,
        binding: String,
        bases: (Option<&str>, Option<&ReviewedBase>),
    ) -> Result<(), String> {
        let common = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        let dir = self.git(&common)?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(Path::new(&dir).join("ade-delivery.lock"))
            .map_err(|e| e.to_string())?;
        lock.try_lock().map_err(|e| e.to_string())?;
        let base = self.git(&["rev-parse", "HEAD"])?;
        let (expected_base, reviewed_base) = bases;
        let reviewed = reviewed_base.is_some();
        if reviewed_base.is_some_and(|r| {
            r.base != base
                || r.binding != binding
                || r.worktree != wt
                || serde_json::to_string(self).as_ref().ok() != Some(&r.ticket)
        }) || expected_base.is_some_and(|oid| oid != base)
        {
            return Err("目标提交已变化".into());
        }
        let registered = format!(
            "worktree {}",
            winc_config::files::canonicalize(wt)
                .map_err(|e| e.to_string())?
                .display()
        );
        if !self
            .git(&["worktree", "list", "--porcelain", "-z"])?
            .split('\0')
            .any(|field| field == registered)
        {
            return Err("派工工作树未在项目中登记".into());
        }
        let sha = self.proof.sha.as_str();
        let verify = |target: &str| -> Result<(), String> {
            self.check()?;
            let git = |args: &[&str]| run(wt, "git", args);
            if self.git(&["rev-parse", "HEAD"])? != target
                || git(&common)? != dir
                || git(&["rev-parse", "--show-toplevel"])?
                    != winc_config::files::canonicalize(wt)
                        .map_err(|e| e.to_string())?
                        .to_string_lossy()
                || git(&["symbolic-ref", "HEAD"])? != format!("refs/heads/{}", self.source)
                || git(&["rev-parse", "HEAD"])? != sha
                || self.git(&["rev-parse", &format!("refs/heads/{}", self.source)])? != sha
                || !git(&[
                    "status",
                    "--porcelain",
                    "--untracked-files=all",
                    "--ignore-submodules=none",
                ])?
                .is_empty()
            {
                return Err("目标或派工工作树变化".into());
            }
            self.git(&[
                "diff",
                "--check",
                "--no-ext-diff",
                "--no-textconv",
                &base,
                sha,
                "--",
            ])?;
            Ok(())
        };
        self.check()?;
        self.git(&["merge-base", "--is-ancestor", &base, sha])?;
        if !ledger.settings.0[0]
            || self.proof.risk != "low"
            || !self.passive_diff(&base, reviewed)?
        {
            return Err("超出自动范围，需要独立审查".into());
        }
        verify(&base)?;
        if self.git(&["rev-parse", "HEAD"])? != base
            || self.git(&["rev-parse", &format!("refs/heads/{}", self.source)])? != sha
        {
            return Err("验收后提交变化".into());
        }
        self.git(&[
            "-c",
            "core.hooksPath=/dev/null",
            "merge",
            "--ff-only",
            "--no-edit",
            "--no-autostash",
            sha,
        ])?;
        ledger.accepted.insert(id.into(), binding);
        ledger.entries.entry(id.into()).or_default().merged = true;
        ledger.save(path)?;
        verify(sha)?;
        if !self.passive_diff(&base, reviewed)? {
            return Err("静态复测失败".into());
        }
        ledger.entries.entry(id.into()).or_default().tested = true;
        if ledger.settings.0[1] {
            ledger.save(path)?;
            verify(sha)?;
            self.git(&[
                "-c",
                "core.hooksPath=/dev/null",
                "push",
                "origin",
                &format!("{sha}:refs/heads/{}", self.target),
            ])?;
            ledger.entries.entry(id.into()).or_default().pushed = true;
        }
        Ok(())
    }
    fn git(&self, args: &[&str]) -> Result<String, String> {
        run(&self.repo, "git", args)
    }
    fn check(&self) -> Result<(), String> {
        if !self.proof.build
            || !self.proof.tests
            || self.proof.evidence.trim().is_empty()
            || !matches!(self.proof.sha.len(), 40 | 64)
            || !self.proof.sha.bytes().all(|x| x.is_ascii_hexdigit())
        {
            return Err("验收证据无效".into());
        }
        for b in [&self.source, &self.target] {
            if b.starts_with('-') {
                return Err("invalid ref".into());
            }
            self.git(&["check-ref-format", &format!("refs/heads/{b}")])?;
        }
        if self.source == self.target
            || self.git(&["symbolic-ref", "HEAD"])? != format!("refs/heads/{}", self.target)
            || self.git(&["rev-parse", "--show-toplevel"])?
                != winc_config::files::canonicalize(&self.repo)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
            || !self
                .git(&[
                    "status",
                    "--porcelain",
                    "--untracked-files=all",
                    "--ignore-submodules=none",
                ])?
                .is_empty()
        {
            return Err("目标错误或工作区不干净".into());
        }
        Ok(())
    }
    /// 对已授权的提案执行快进合入并保存各个阶段。
    ///
    /// # Errors
    ///
    /// 校验、快进合入、复测、推送或状态持久化失败时返回错误原因。
    pub fn execute(
        &self,
        p: &mut Progress,
        push: bool,
        settings: &Settings,
        mut save: impl FnMut(&Progress) -> Result<(), String>,
    ) -> Result<(), String> {
        self.check()?;
        let common = self.git(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(Path::new(&common).join("ade-delivery.lock"))
            .map_err(|e| e.to_string())?;
        file.try_lock().map_err(|e| e.to_string())?;
        self.check()?;
        let sha = self.proof.sha.as_str();
        let head = self.git(&["rev-parse", "HEAD"])?;
        let merged = self
            .git(&["merge-base", "--is-ancestor", sha, "HEAD"])
            .is_ok();
        if merged && !p.merged && !settings.0[3] {
            return Err("外部合入识别已关闭".into());
        }
        if !merged {
            if p.merged || self.git(&["rev-parse", &format!("refs/heads/{}", self.source)])? != sha
            {
                return Err("SHA 已变化".into());
            }
            self.git(&["merge", "--ff-only", "--no-edit", sha])?;
        }
        p.merged = true;
        save(p)?;
        if merged && head != sha {
            return Err("已外部合入，目标另有提交，禁止代推".into());
        }
        let verify = || -> Result<(), String> {
            self.check()?;
            if self.git(&["rev-parse", "HEAD"])? != sha {
                return Err("目标变化".into());
            }
            Ok(())
        };
        verify()?;
        if !p.tested && (settings.0[2] || push) {
            run(&self.repo, "cargo", &["check", "--all-targets", "--locked"])?;
            run(&self.repo, "cargo", &["test", "--locked"])?;
            verify()?;
            p.tested = true;
            save(p)?;
        }
        let dst = format!("refs/heads/{}", self.target);
        if settings.0[3]
            && self
                .git(&["ls-remote", "--heads", "origin", &dst])
                .is_ok_and(|v| v.split_whitespace().next() == Some(sha))
        {
            p.pushed = true;
        }
        if push && !p.pushed && p.tested {
            verify()?;
            self.git(&["push", "origin", &format!("{sha}:{dst}")])?;
            p.pushed = true;
        }
        save(p)
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
/// 本地交付设置与进度。
pub struct Ledger {
    /// 全局策略。
    pub settings: Settings,
    /// 仅桌面验收后记录，绑定完整提案与派工。
    #[serde(default)]
    pub accepted: std::collections::BTreeMap<String, String>,
    /// 已人工关闭或归档的提案（`item_id -> reason`）。
    #[serde(default)]
    pub dismissed: std::collections::BTreeMap<String, String>,
    /// 按任务编号索引。
    pub entries: std::collections::BTreeMap<String, Progress>,
}
impl Ledger {
    /// 判断提案是否已在桌面端完结（已合入且无错误，或已人工关闭/归档）。
    pub fn is_closed(&self, id: &str) -> bool {
        self.dismissed.contains_key(id)
            || self
                .entries
                .get(id)
                .is_some_and(|p| p.merged && p.error.is_empty())
    }
    /// 加载持久化快照。
    ///
    /// # Errors
    ///
    /// 读取或反序列化账本文件失败（文件不存在除外）时返回错误原因。
    pub fn load(path: &Path) -> Result<Self, String> {
        match fs::read(path) {
            Ok(v) => serde_json::from_slice(&v).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.to_string()),
        }
    }
    /// 原子替换快照。
    ///
    /// # Errors
    ///
    /// 序列化、写入临时文件或原子重命名失败时返回错误原因。
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let tmp = path.with_extension("delivery.tmp");
        fs::write(&tmp, serde_json::to_vec(self).map_err(|e| e.to_string())?)
            .and_then(|()| fs::rename(tmp, path))
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delivery_git_retry_and_local_push() {
        let root = std::env::temp_dir().join(format!(
            "ade-delivery-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let repo = root.join("sandbox");
        let remote = root.join("remote.git");
        run(&root, "git", &["init", "--bare", "remote.git"]).unwrap();
        run(&root, "git", &["init", "-b", "base", "sandbox"]).unwrap();
        let git = |args: &[&str]| run(&repo, "git", args).unwrap();
        git(&["config", "user.name", "fixture"]);
        git(&["config", "user.email", "test@example.invalid"]);
        git(&["config", "commit.gpgsign", "false"]);
        git(&["remote", "add", "origin", remote.to_str().unwrap()]);
        fs::create_dir(repo.join("src")).unwrap();
        fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname='sample'\nversion='0.1.0'\nedition='2021'\n",
        )
        .unwrap();
        fs::write(repo.join(".gitignore"), "target/").unwrap();
        fs::write(repo.join("src/lib.rs"), "").unwrap();
        run(&repo, "cargo", &["generate-lockfile", "--offline"]).unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "base"]);
        git(&["switch", "-c", "topic"]);
        fs::write(repo.join("README.md"), "ok").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "docs"]);
        let sha = git(&["rev-parse", "HEAD"]);
        git(&["switch", "base"]);
        let t = Ticket {
            repo: repo.clone(),
            source: "topic".into(),
            target: "base".into(),
            review: "review".into(),
            proof: Review {
                sha: sha.clone(),
                risk: "low".into(),
                tests: true,
                build: true,
                evidence: "fixture".into(),
            },
        };
        let mut p = Progress::default();
        assert!(t.automatic(&Settings::default()).unwrap());
        let mut high = t.clone();
        high.proof.risk = "unknown".into();
        assert!(!high.automatic(&Settings::default()).unwrap());
        let settings = Settings::default();
        let mut stale = t.clone();
        stale.proof.sha = "a".repeat(40);
        assert!(stale.execute(&mut p, false, &settings, |_| Ok(())).is_err());
        let mut wrong = t.clone();
        wrong.target = "other".into();
        assert!(wrong.execute(&mut p, false, &settings, |_| Ok(())).is_err());
        let mut failed = t.clone();
        failed.proof.tests = false;
        assert!(
            failed
                .execute(&mut p, false, &settings, |_| Ok(()))
                .is_err()
        );
        assert!(!p.merged);
        fs::write(repo.join("dirty"), "").unwrap();
        assert!(t.execute(&mut p, false, &settings, |_| Ok(())).is_err());
        fs::remove_file(repo.join("dirty")).unwrap();
        // 模拟合入后复测被中断，重试不得再次合入。
        assert!(
            t.execute(&mut p, false, &settings, |_| Err("interrupted".into()))
                .is_err()
        );
        assert!(p.merged && !p.tested);
        assert_eq!(git(&["rev-parse", "HEAD"]), sha);
        t.execute(&mut p, false, &settings, |_| Ok(())).unwrap();
        assert!(p.merged && p.tested && !p.pushed);
        assert!(git(&["ls-remote", "origin"]).is_empty());
        t.execute(&mut p, true, &settings, |_| Ok(())).unwrap();
        assert!(p.pushed);
        let mut observed = Progress::default();
        t.reconcile(&mut observed).unwrap();
        assert!(observed.merged && observed.pushed && !observed.tested);
        let mut external = Progress::default();
        t.execute(&mut external, false, &settings, |_| Ok(()))
            .unwrap();
        assert!(external.merged && external.pushed);
        assert_eq!(git(&["rev-parse", "HEAD"]), sha);
        assert_eq!(t.check_ancestor_readonly().as_deref(), Some("base"));
        // 兼容旧版账本 JSON（无 dismissed 字段）
        let legacy: Ledger =
            serde_json::from_str(r#"{"settings":[true,false,true,true,true],"entries":{}}"#)
                .unwrap();
        assert!(!legacy.is_closed("item-1"));
        let mut dismissed_ledger = legacy;
        dismissed_ledger
            .dismissed
            .insert("item-1".into(), "已合入 base，人工关闭".into());
        assert!(dismissed_ledger.is_closed("item-1"));
        fs::remove_dir_all(root).unwrap();
    }
}
