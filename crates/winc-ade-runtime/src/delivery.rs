//! Delivery proposals are untrusted until independently accepted in the local UI.
use crate::{BotItemKind, BotItemRecord, BotItemVerdict, DispatchRecord};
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
    if i.kind != BotItemKind::Review
        || i.verdict != Some(BotItemVerdict::Pass)
        || i.from_bot == i.to_bot
    {
        return None;
    }
    let proof: Review = serde_json::from_str(&i.note).ok()?;
    if !proof.tests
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
    let o = Command::new(exe)
        .args(args)
        .current_dir(path)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(format!("{exe} {} {}", args[0], o.status));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_owned())
}
impl Ticket {
    /// Verify the exact immutable proposal with an independently provisioned reviewer key.
    pub fn authenticate(
        &self,
        dir: &Path,
        id: &str,
        reviewer: &str,
        body: &str,
    ) -> Result<(), String> {
        use std::io::Write;
        use std::process::Stdio;
        let safe = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|x| x.is_ascii_alphanumeric() || matches!(x, b'-' | b'_'))
        };
        if !safe(id) || !safe(reviewer) || serde_json::to_string(self).ok().as_deref() != Some(body)
        {
            return Err("无效验收记录".into());
        }
        let mut child = Command::new("ssh-keygen")
            .args(["-Y", "verify", "-n", "winc-ade", "-I", reviewer, "-f"])
            .arg(dir.join("ade-architects"))
            .arg("-s")
            .arg(dir.join(format!("{id}.sig")))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let sent = child
            .stdin
            .take()
            .is_some_and(|mut w| w.write_all(body.as_bytes()).is_ok());
        if child.wait().is_ok_and(|s| s.success()) && sent {
            Ok(())
        } else {
            Err("需要独立架构师签署此合入单".into())
        }
    }
    /// Reconcile a signed proposal using local history and the remote branch.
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
    pub fn automatic(&self, settings: &Settings) -> Result<bool, String> {
        if !settings.0[0] || self.proof.risk != "low" {
            return Ok(false);
        }
        self.check()?;
        let paths = self.git(&[
            "diff",
            "--no-renames",
            "--name-only",
            "-z",
            "HEAD",
            &self.proof.sha,
            "--",
        ])?;
        let files = paths.split_terminator('\0').collect::<Vec<_>>();
        Ok(!files.is_empty()
            && files.len() <= 8
            && files.iter().all(|f| {
                !f.starts_with('.')
                    && !f.contains("/.")
                    && !f.contains("..")
                    && (f.ends_with(".md")
                        || f.ends_with(".css")
                        || f.ends_with(".ftl")
                        || f.starts_with("tests/") && f.ends_with(".rs"))
            }))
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
                != self
                    .repo
                    .canonicalize()
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
            || !self.git(&["status", "--porcelain"])?.is_empty()
        {
            return Err("目标错误或工作区不干净".into());
        }
        Ok(())
    }
    /// 对已授权的提案执行快进合入并保存各个阶段。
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
    /// 按任务编号索引。
    pub entries: std::collections::BTreeMap<String, Progress>,
}
impl Ledger {
    /// 加载持久化快照。
    pub fn load(path: &Path) -> Result<Self, String> {
        match fs::read(path) {
            Ok(v) => serde_json::from_slice(&v).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.to_string()),
        }
    }
    /// 原子替换快照。
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let tmp = path.with_extension("delivery.tmp");
        fs::write(&tmp, serde_json::to_vec(self).map_err(|e| e.to_string())?)
            .and_then(|()| fs::rename(tmp, path))
            .map_err(|e| e.to_string())
    }
}

pub(crate) fn attest(dir: &Path, i: &BotItemRecord, key: &Path) -> Result<(), String> {
    use std::io::Write;
    use std::process::Stdio;
    let t = Ticket::read(i).ok_or("invalid ticket")?;
    if !i
        .id
        .strip_prefix("item-")
        .is_some_and(|v| v.parse::<u64>().is_ok())
        || !key.is_absolute()
    {
        return Err("invalid id or key path".into());
    }
    let mut child = Command::new("ssh-keygen")
        .args(["-Y", "sign", "-n", "winc-ade", "-f"])
        .arg(key)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let sent = child
        .stdin
        .take()
        .is_some_and(|mut w| w.write_all(i.note.as_bytes()).is_ok());
    let o = child.wait_with_output().map_err(|e| e.to_string())?;
    if !sent || !o.status.success() {
        return Err("签署失败".into());
    }
    let tmp = format!("{}-{}", i.id, std::process::id());
    let path = dir.join(format!("{tmp}.sig"));
    fs::write(&path, o.stdout).map_err(|e| e.to_string())?;
    let result = t
        .authenticate(dir, &tmp, &i.to_bot, &i.note)
        .and_then(|()| {
            fs::rename(&path, dir.join(format!("{}.sig", i.id))).map_err(|e| e.to_string())
        });
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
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
        let key = root.join("fixture_key");
        run(
            &root,
            "ssh-keygen",
            &["-q", "-t", "ed25519", "-N", "", "-f", "fixture_key"],
        )
        .unwrap();
        fs::write(
            root.join("ade-architects"),
            format!(
                "architect {}",
                fs::read_to_string(key.with_extension("pub")).unwrap()
            ),
        )
        .unwrap();
        let body = serde_json::to_string(&t).unwrap();
        fs::write(root.join("item-1"), &body).unwrap();
        run(
            &root,
            "ssh-keygen",
            &[
                "-Y",
                "sign",
                "-n",
                "winc-ade",
                "-f",
                "fixture_key",
                "item-1",
            ],
        )
        .unwrap();
        t.authenticate(&root, "item-1", "architect", &body).unwrap();
        assert!(t.authenticate(&root, "item-1", "worker", &body).is_err());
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
        fs::remove_dir_all(root).unwrap();
    }
}
