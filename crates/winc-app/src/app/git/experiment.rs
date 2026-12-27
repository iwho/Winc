//! 顶部工作区标签的“合回”和“丢弃”。后台重新核对分支和提交，确认后才改变工作树。
use super::branch::Then;
use crate::app::{AlertButton, App, NoticeKind, UserEvent, agent::WorktreeAgentState};
use std::path::{Path, PathBuf};
use winc_editor::{
    format::Cancel,
    git::{Git, Head, Operation, Worktree},
};
use winc_i18n::t;

#[derive(Debug, Clone)]
pub(crate) struct Plan {
    source: Worktree,
    target: Worktree,
    count: String,
    files: usize,
    message: String,
    children: bool,
    squash: bool,
    cleanup: bool,
    tree: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) enum Step {
    Review(Plan, bool),
    Prepare(Plan),
    Ready(Plan),
    Select(Plan),
    Aborted,
    Stop(PathBuf),
    Verify(Plan, Option<String>, bool),
    Remove(Plan, bool),
}

fn event(step: Step) -> UserEvent {
    UserEvent::Experiment(Box::new(step))
}
fn next(step: Step) -> Result<(String, Then), String> {
    Ok((String::new(), Then::Experiment(Box::new(step))))
}
fn changed() -> String {
    t!("git-experiment-changed").to_owned()
}

impl Plan {
    fn tip(&self) -> &str {
        self.source.oid.as_deref().unwrap_or_default()
    }
    fn base(&self) -> &str {
        self.target.oid.as_deref().unwrap_or_default()
    }
    fn name(&self) -> &str {
        self.source.branch().unwrap_or_default()
    }
    fn destination(&self) -> &str {
        self.target.branch().unwrap_or_default()
    }
    fn matches(&self, root: &Path, status: &winc_editor::git::Status) -> bool {
        self.target.path == root
            && status.oid.as_deref() == Some(self.base())
            && matches!(&status.head,Some(Head::Branch(b)) if b==self.destination())
    }

    fn check(&mut self, git: &Git, root: &Path, committed: bool) -> Result<(), String> {
        let cancel = Cancel::default();
        let trees = git.worktrees(root, &cancel)?;
        if !trees.iter().skip(1).any(|w| w == &self.source)
            || !trees.iter().any(|w| {
                w.path == self.target.path
                    && w.branch() == self.target.branch()
                    && (committed || w.oid == self.target.oid)
            })
            || self.source.locked
            || self.source.prunable
            || self.source.path == self.target.path
        {
            return Err(changed());
        }
        self.children = trees.iter().any(|w| {
            w.origin
                .as_ref()
                .is_some_and(|o| o.branch == self.name() || o.path == self.source.path)
        });
        let check = git.check_worktree(root, &self.source, &cancel)?;
        self.files = check.changed + check.untracked;
        if git.status(&self.source.path, &cancel)?.operation.is_some() {
            return Err(t!("git-experiment-busy").into());
        }
        Ok(())
    }
}

impl App {
    pub(crate) fn experiment_index(&self, path: &Path) -> Option<usize> {
        if winc_backend::is_remote(path) {
            return None;
        }
        self.git
            .worktrees
            .iter()
            .enumerate()
            .skip(1)
            .find_map(|(i, w)| {
                (w.path == path
                    && !w.prunable
                    && w.branch().is_some()
                    && w.oid.is_some()
                    && w.origin
                        .as_ref()
                        .is_none_or(|o| Some(o.experiment.as_str()) == w.branch()))
                .then_some(i)
            })
    }

    fn experiment_idle(&mut self, p: &Plan) -> bool {
        if self.git.branch.running.is_some() || self.git.commit.pending() {
            self.flash(t!("git-op-busy"));
            return false;
        }
        for path in [&p.source.path, &p.target.path] {
            if self.workspace_unsaved(path)
                || self.link.shared.window_with(path, self.link.key).is_some()
            {
                self.notify(NoticeKind::Warning, t!("git-experiment-busy").to_owned());
                return false;
            }
            if matches!(
                self.agent_worktree_state(path),
                WorktreeAgentState::Running | WorktreeAgentState::Waiting
            ) {
                let path = path.clone();
                self.show_alert(
                    t!("git-experiment-stop"),
                    &path.display().to_string(),
                    vec![
                        AlertButton::cancel(t!("common-cancel")),
                        AlertButton::new(t!("git-experiment-stop-button")),
                    ],
                    None,
                    move |i, _| (i == 1).then(|| event(Step::Stop(path.clone()))),
                );
                return false;
            }
        }
        true
    }

    pub(in crate::app) fn plan_experiment(
        &mut self,
        path: PathBuf,
        chosen: Option<usize>,
        discard: bool,
    ) {
        let Some(i) = self.experiment_index(&path) else {
            return;
        };
        self.git.experiment_selection = None;
        let source = self.git.worktrees[i].clone();
        let origin = source.origin.as_ref().and_then(|o| {
            self.git
                .worktrees
                .iter()
                .position(|w| w.branch() == Some(o.branch.as_str()))
        });
        let target = chosen
            .or(origin)
            .or_else(|| discard.then_some(0))
            .and_then(|j| self.git.worktrees.get(j))
            .filter(|w| w.path != path && !w.prunable && w.branch().is_some() && w.oid.is_some());
        let Some(target) = target.cloned() else {
            self.notify(NoticeKind::Warning, t!("git-experiment-missing").to_owned());
            return;
        };
        let plan = Plan {
            source,
            target,
            count: String::new(),
            message: String::new(),
            files: 0,
            children: false,
            squash: true,
            cleanup: false,
            tree: None,
        };
        self.inspect_experiment(plan, discard, None);
    }

    fn inspect_experiment(&mut self, mut plan: Plan, discard: bool, after_commit: Option<String>) {
        if !self.experiment_idle(&plan) {
            return;
        }
        self.git_operate_then(t!("git-experiment-review").into(), move |git, root| {
            if let Some(oid) = after_commit {
                let trees = git.worktrees(root, &Cancel::default())?;
                let Some(updated) = trees.iter().find(|tree| {
                    tree.path == plan.source.path
                        && tree.branch() == plan.source.branch()
                        && tree.oid.as_ref().is_some_and(|tip| tip.starts_with(&oid))
                }) else {
                    return Err(changed());
                };
                plan.source = updated.clone();
            }
            plan.check(git, root, false)?;
            if discard && plan.children {
                return Err(t!("git-experiment-children").into());
            }
            (plan.count, plan.message) = git.experiment_summary(root, plan.base(), plan.tip())?;
            next(Step::Review(plan, discard))
        });
    }

    fn review_experiment(&mut self, p: Plan, discard: bool) {
        let title = format!("{} → {}", p.name(), p.destination());
        let cancel = AlertButton::cancel(t!("common-cancel"));
        if discard {
            let detail = t!(
                "git-experiment-discard-detail",
                files = p.files,
                count = p.count.as_str()
            );
            let label = t!("git-worktree-remove-delete-branch", branch = p.name());
            let remove = AlertButton {
                destructive: true,
                ..AlertButton::new(t!("git-worktree-remove-button"))
            };
            self.show_alert(
                &t!("git-worktree-remove-confirm", name = p.name()),
                &format!("{title}\n\n{detail}"),
                vec![cancel, remove],
                Some((&label, true)),
                move |i, checked| (i == 1).then(|| event(Step::Verify(p.clone(), None, checked))),
            );
            return;
        }
        let mut detail = t!(
            "git-experiment-details",
            files = p.files,
            count = p.count.as_str()
        );
        let mut buttons = Vec::new();
        let can_merge = p.count != "0";
        if can_merge {
            buttons.push(AlertButton::new(t!("git-experiment-squash")));
            buttons.push(AlertButton::new(t!("git-experiment-merge")));
        }
        if p.files > 0 {
            buttons.push(AlertButton::new(t!("git-experiment-select")))
        }
        if buttons.is_empty() {
            self.flash(t!("git-experiment-none"));
            return;
        }
        buttons.push(cancel);
        let clean = p.files == 0 && !p.children;
        if !clean {
            detail.push_str("\n\n");
            detail.push_str(t!("git-experiment-keep"))
        }
        self.show_alert(
            &title,
            &detail,
            buttons,
            clean.then_some((t!("git-experiment-cleanup"), true)),
            move |i, checked| {
                if can_merge && i < 2 {
                    let mut plan = p.clone();
                    plan.squash = i == 0;
                    plan.cleanup = clean && checked;
                    Some(event(Step::Prepare(plan)))
                } else if p.files > 0 && i == if can_merge { 2 } else { 0 } {
                    Some(event(Step::Select(p.clone())))
                } else {
                    None
                }
            },
        );
    }

    pub(in crate::app) fn experiment_step(&mut self, step: Step) {
        match step {
            Step::Review(p, discard) => self.review_experiment(p, discard),
            Step::Select(p) => {
                self.switch_worktree(&p.source.path);
                if self.editor.root() == Some(&p.source.path) {
                    self.git.experiment_selection = Some(p);
                    self.show_commit();
                }
            }
            Step::Aborted => {
                if let Some(p) = self.git.experiment.take()
                    && self.git.commit.message.text() == p.message
                {
                    self.git.commit.message.set_text("");
                }
                self.git_refresh();
                self.flash(t!("git-op-abort-merge"));
            }
            Step::Stop(path) => {
                self.switch_worktree(&path);
                if self.editor.root() == Some(path.as_path()) {
                    if let Some(panel) = self.agent.as_mut().filter(|p| p.can_stop()) {
                        panel.stop()
                    }
                    if let Some(panel) = self.agent_split.peer.as_mut().filter(|p| p.can_stop()) {
                        panel.stop()
                    }
                }
            }
            Step::Prepare(mut p) => {
                if self.git.experiment.is_some() {
                    self.notify(
                        NoticeKind::Warning,
                        t!("git-experiment-prepared").to_owned(),
                    );
                    return;
                }
                if !self.experiment_idle(&p) {
                    return;
                }
                self.switch_worktree(&p.target.path);
                if self.editor.root() != Some(p.target.path.as_path()) {
                    return;
                }
                self.git_operate_in(
                    p.target.path.clone(),
                    t!("git-experiment-review").into(),
                    move |git, root| {
                        let files = p.files;
                        p.check(git, root, false)?;
                        if p.files != files || (p.cleanup && p.children) {
                            return Err(changed());
                        }
                        git.prepare_experiment(root, p.destination(), p.base(), p.tip(), p.squash)?;
                        p.tree = git.experiment_tree(root).ok();
                        if p.squash
                            && p.tree.is_some()
                            && git.status(root, &Cancel::default())?.entries.is_empty()
                        {
                            return Err(t!("git-experiment-none").into());
                        }
                        next(Step::Ready(p))
                    },
                );
            }
            Step::Ready(p) => {
                if self.editor.root() != Some(p.target.path.as_path()) {
                    return;
                }
                self.git.commit.amend = false;
                if self.git.commit.message_unwritten() {
                    self.git.commit.message.set_text(&p.message);
                }
                self.git.cancel_refresh();
                self.git.experiment = Some(p);
                self.show_commit();
                self.notify(NoticeKind::Info, t!("git-experiment-prepared").to_owned());
            }
            Step::Verify(mut p, oid, delete) => {
                if !self.experiment_idle(&p) {
                    return;
                }
                self.switch_worktree(&p.target.path);
                if self.editor.root() != Some(p.target.path.as_path()) {
                    return;
                }
                self.git_operate_in(
                    p.target.path.clone(),
                    t!("git-experiment-review").into(),
                    move |git, root| {
                        let files = p.files;
                        p.check(git, root, oid.is_some())?;
                        if p.children {
                            return Err(t!("git-experiment-children").into());
                        }
                        if files != p.files {
                            return Err(changed());
                        }
                        if let Some(oid) = oid
                            && (p.files > 0
                                || !p.tree.as_ref().is_some_and(|tree| {
                                    git.experiment_committed(root, &oid, p.base(), tree)
                                }))
                        {
                            return Err(t!("git-experiment-keep").into());
                        }
                        next(Step::Remove(p, delete))
                    },
                );
            }
            Step::Remove(p, delete) => {
                if self.editor.root() != Some(p.target.path.as_path()) || !self.experiment_idle(&p)
                {
                    return;
                }
                if let Err(e) = (self.trash)(&p.source.path) {
                    self.notify(
                        NoticeKind::Error,
                        t!(
                            "git-worktree-trash-failed",
                            name = p.name(),
                            error = e.to_string()
                        ),
                    );
                    return;
                }
                self.forget_workspace(&p.source.path);
                let path = self.git_path_arg(&p.source.path);
                self.git_operate_in(
                    p.target.path.clone(),
                    t!("git-op-remove-worktree", name = p.name()),
                    move |git, root| {
                        git.operate(root, &["worktree", "remove", "--end-of-options", &path])?;
                        if delete {
                            let trees = git.worktrees(root, &Cancel::default())?;
                            if trees.iter().any(|w| w.branch() == Some(p.name())) {
                                return Err(changed());
                            }
                            git.operate(
                                root,
                                &[
                                    "update-ref",
                                    "-d",
                                    &format!("refs/heads/{}", p.name()),
                                    p.tip(),
                                ],
                            )?;
                        }
                        Ok((String::new(), Then::Refresh))
                    },
                );
            }
        }
    }

    pub(super) fn experiment_status(&mut self, root: &Path, status: &mut winc_editor::git::Status) {
        let Some(p) = self
            .git
            .experiment
            .as_ref()
            .filter(|p| p.target.path == root)
        else {
            return;
        };
        if p.matches(root, status) {
            if !p.squash && status.operation == Some(Operation::Merge) {
                return;
            }
            if p.squash
                && status.operation.is_none()
                && !status.entries.is_empty()
                && status
                    .git_dir
                    .as_ref()
                    .is_some_and(|dir| winc_backend::fs::is_file(dir.join("SQUASH_MSG")))
            {
                status.operation = Some(Operation::Merge);
                return;
            }
        }
        // 外部提交或中止不能让后续无关的提交触发清理。
        if !self.git.commit.busy && self.git.branch.running.is_none() {
            self.git.experiment = None;
        }
    }

    pub(super) fn experiment_abort(&mut self) -> bool {
        let Some(p) = self
            .git
            .experiment
            .as_ref()
            .filter(|p| {
                self.git.root.as_ref() == Some(&p.target.path)
                    && self
                        .git
                        .status
                        .as_ref()
                        .is_some_and(|s| p.matches(&p.target.path, s))
            })
            .cloned()
        else {
            return false;
        };
        self.git_operate_then(t!("git-op-abort-merge").into(), move |git, root| {
            if p.squash {
                git.abort_experiment(root, p.destination(), p.base())?;
            } else {
                git.abort_operation(root, Operation::Merge)?;
            }
            next(Step::Aborted)
        });
        true
    }

    pub(in crate::app::git) fn experiment_committed(&mut self, root: &Path, oid: &str) {
        if self
            .git
            .experiment_selection
            .as_ref()
            .is_some_and(|p| p.source.path == root)
            && let Some(p) = self.git.experiment_selection.take()
        {
            self.inspect_experiment(p, false, Some(oid.to_owned()));
            return;
        }
        if self
            .git
            .experiment
            .as_ref()
            .is_some_and(|p| p.target.path == root)
            && let Some(p) = self.git.experiment.take()
        {
            self.flash(t!("git-experiment-done", name = p.destination()));
            if p.cleanup {
                self.experiment_step(Step::Verify(p, Some(oid.to_owned()), true))
            }
        }
    }
}
