//! 提交前修复和格式化：开着时（提交按钮的菜单），提交前先用修复工具、再用格式化工具整理要提交的
//! 文件，再提交。
//!
//! 只整理整个文件都提交的：勾选式下有取消勾选的改动、暂存视图中只暂存了一部分的文件照原样
//! 提交，否则整理后的内容与选好的改动对不上。工具与手动格式化相同；未配置外部格式化命令时可回退
//! 到已运行且支持格式化的语言服务器；还没有允许运行的项目工具不在提交途中询问，跳过对应的文件。
//! 格式化在磁盘上进行：勾选式下打开着的文件先保存；暂存视图提交的是暂存区，有未保存修改、或磁盘
//! 上与暂存区不同的文件不整理，暂存区只多出格式的变化。

use std::collections::VecDeque;

use ropey::Rope;
use winc_core::{Indent, LineEnding};
use winc_editor::format::{Cancel as FormatCancel, Job, Survey, Task};
use winc_editor::git::Change;
use winc_lsp::{InteractiveResponse, PositionEncoding, RequestError, RequestId, Response};

use super::*;
use crate::app::NoticeKind;
use crate::app::editor::format::{CommitPlan, CommitTool};
use crate::app::lsp::ServerKey;

/// 待交给语言服务器格式化的单个文件快照。
struct CommitLspJob {
    path: PathBuf,
    repo: PathBuf,
    key: ServerKey,
    language_id: &'static str,
    indent: Indent,
    tab_width: usize,
    line_ending: LineEnding,
    original_text: String,
    rope: Rope,
    fix_touched: bool,
}

/// 后台 CLI 阶段交回主线程的 LSP 格式化批次。
pub(super) struct CommitLspBatch {
    jobs: Vec<CommitLspJob>,
    done: usize,
    failed: usize,
    tasks: Vec<Task>,
    root: PathBuf,
    staging: bool,
}

struct InFlightLspJob {
    job: CommitLspJob,
    wake: u64,
    request_id: RequestId,
    uri: String,
    encoding: PositionEncoding,
    temp_open: bool,
}

/// 主线程顺序执行提交前 LSP 格式化的状态机。
pub(super) struct CommitLspState {
    pending: VecDeque<CommitLspJob>,
    current: Option<InFlightLspJob>,
    ready_to_write: Vec<CommitLspJob>,
    done: usize,
    failed: usize,
    tasks: Vec<Task>,
    root: PathBuf,
    staging: bool,
}

impl App {
    /// 提交前修复和格式化：开着其中一项、这次还没整理过时在后台整理要提交的文件，返回 `true`，
    /// 提交等整理完再继续（[`App::reformatted`]）。整理过一次后放行这一次提交。
    pub(super) fn reformat_first(&mut self) -> bool {
        let tasks = [
            (self.state.commit_fix, Task::Fix),
            (self.state.commit_reformat, Task::Format),
        ]
        .into_iter()
        .filter_map(|(on, task)| on.then_some(task))
        .collect::<Vec<Task>>();
        if std::mem::take(&mut self.git.commit.reformat_passed) || tasks.is_empty() {
            return false;
        }
        let Some(status) = self.git.status.as_ref() else {
            return false;
        };
        let staging = self.git.commit.staging();
        let whole = |entry: &Entry| {
            let gone = [entry.staged, entry.unstaged].contains(&Some(Change::Deleted));
            !gone && !entry.is_dir && !entry.conflicted()
        };
        let paths: Vec<PathBuf> = if staging {
            let staged = status.entries.iter().filter(|e| e.staged.is_some());
            staged
                .filter(|e| e.unstaged.is_none() && whole(e))
                .map(|e| e.path.clone())
                .collect()
        } else {
            let commit = &self.git.commit;
            let picked = commit.picked_entries(status);
            picked
                .filter(|e| whole(e) && !commit.skips_hunks(e))
                .map(|e| e.path.clone())
                .collect()
        };
        // 其他仓库里一并提交的文件同样先整理，记下所在的仓库：暂存区视图中整理后要重新暂存。
        let root = self.git.root.clone().unwrap_or_default();
        let mut targets: Vec<(PathBuf, PathBuf)> =
            paths.into_iter().map(|p| (p, root.clone())).collect();
        targets.extend(self.other_reformat_paths());
        if !staging {
            let paths: Vec<PathBuf> = targets.iter().map(|(p, _)| p.clone()).collect();
            if !self.save_dirty_documents(&paths) {
                return false;
            }
        }
        let project = self.project_format();
        // 每个文件依次修复、格式化，与保存时的先后相同。
        let tools: Vec<(PathBuf, PathBuf, Vec<CommitTool>, Option<ServerKey>)> = (targets
            .into_iter())
        .map(|(path, repo)| {
            let tools: Vec<CommitTool> = (tasks.iter())
                .filter_map(|&task| self.commit_tool(&path, project.as_ref(), task))
                .collect();
            let lsp = if self.state.commit_reformat {
                tools
                    .iter()
                    .find(|tool| tool.is_format() && !tool.has_configured())
                    .and_then(|tool| self.commit_lsp_format_server(&path, tool.language_id()))
            } else {
                None
            };
            (path, repo, tools, lsp)
        })
        .filter(|(_, _, tools, _)| !tools.is_empty())
        .collect();
        if tools.is_empty() {
            return false;
        }
        let formatter = self.format.formatter.clone();
        let sender = self.git.commit.results.0.clone();
        let known = self.lsp_choices();
        // 选择工具要逐级检查项目中的文件，与格式化一起在后台进行。
        // 后台核对用户对项目工具的选择时，使用开始整理时状态的副本。
        let workspace = self.editor.root().map(Path::to_path_buf);
        let links = self.editor.folder_links();
        let mut dirty = HashSet::new();
        let mut indents = HashMap::new();
        if staging || self.state.commit_reformat {
            for doc in &self.editor.documents {
                let Some(path) = &doc.path else { continue };
                if staging && doc.is_dirty() {
                    // 暂存区视图不整理有未保存修改的文件，以免重新暂存时把它们带进提交。
                    dirty.insert(path.clone());
                } else if self.state.commit_reformat && doc.holds_file_text() {
                    // 已打开的文件沿用文档缩进（含状态栏选择），其余文件在后台从磁盘内容识别。
                    indents.insert(
                        path.clone(),
                        (doc.indent(), doc.tab_width(self.editor.tab_width)),
                    );
                }
            }
        }
        let state = self.state.clone();
        self.git.commit.busy = true;
        self.run_git_job(move |git, root| {
            let mut changed: Vec<(PathBuf, PathBuf)> = Vec::new();
            let mut lsp_jobs: Vec<CommitLspJob> = Vec::new();
            let mut failed = 0;
            // 各文件共用一次查询：同一级目录中的同一个文件只检查一次。
            let mut survey = Survey::default();
            for (path, repo, tools, lsp_server) in tools {
                // 符号链接指向的文件不在这次提交中，不整理。
                let regular = winc_backend::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file());
                let document = std::cell::LazyCell::new(|| links.document_path(&path));
                if !regular || (!dirty.is_empty() && dirty.contains(&*document)) {
                    continue;
                }
                // 状态可能已经过时：磁盘上的内容此刻与暂存区不同的文件照原样提交。
                let matches = || (git.as_ref()).is_ok_and(|git| git.matches_index(&repo, &path));
                if staging && !matches() {
                    continue;
                }
                let Ok(bytes) = winc_backend::fs::read(&path) else {
                    continue;
                };
                let Ok(text) = String::from_utf8(bytes) else {
                    continue;
                };
                let mut rope = Rope::from_str(&text);
                let line_ending = LineEnding::detect(&rope);
                let resolve_indent = |tool: &CommitTool, rope: &Rope| -> (Indent, usize) {
                    if !indents.is_empty()
                        && let Some(&open) = indents.get(&*document)
                    {
                        open
                    } else {
                        let (default, width) = tool.indent;
                        (winc_core::indent::detect(rope).unwrap_or(default), width)
                    }
                };
                // 某一步没有成功：这个文件照原样提交，不写下其余几步的结果。
                let (mut touched, mut broke, mut queued_lsp) = (false, false, false);
                for tool in tools {
                    let lsp = lsp_server.as_ref().map(|key| (key, known.as_slice()));
                    let (mut plan, timeout) = match tool.plan(
                        &mut survey,
                        &formatter,
                        &path,
                        workspace.as_deref(),
                        &state,
                        lsp,
                    ) {
                        CommitPlan::Cli(plan, timeout) => (*plan, timeout),
                        CommitPlan::Lsp => {
                            let Some(key) = lsp_server.clone() else {
                                continue;
                            };
                            let (indent, width) = resolve_indent(&tool, &rope);
                            lsp_jobs.push(CommitLspJob {
                                path: path.clone(),
                                repo: repo.clone(),
                                key,
                                language_id: tool.language_id(),
                                indent,
                                tab_width: width,
                                line_ending,
                                original_text: text.clone(),
                                rope: rope.clone(),
                                fix_touched: touched,
                            });
                            queued_lsp = true;
                            break;
                        }
                        CommitPlan::Skip => continue,
                    };
                    if plan.uses_indent() {
                        let (indent, width) = resolve_indent(&tool, &rope);
                        plan.set_indent(indent, width);
                    }
                    let job = Job {
                        plan,
                        text: rope.clone(),
                        line_ending,
                        timeout,
                    };
                    let Ok(result) = formatter.run(job, &FormatCancel::default()) else {
                        broke = true;
                        break;
                    };
                    for change in &result.changes {
                        change.apply(&mut rope);
                    }
                    touched |= !result.changes.is_empty();
                }
                if queued_lsp {
                    continue;
                }
                failed += usize::from(broke);
                if broke || !touched {
                    continue;
                }
                if save_reformatted_file(&path, text.as_bytes(), &rope) {
                    changed.push((path, repo));
                } else {
                    failed += 1;
                }
            }
            // 暂存区视图提交的是暂存区：整理过的文件在各自的仓库里重新暂存。
            let restage_failed = if staging && let Ok(git) = git {
                restage_by_repo(git, &changed)
            } else {
                0
            };
            failed += restage_failed;
            let done = changed.len().saturating_sub(restage_failed);
            let outcome = if lsp_jobs.is_empty() {
                Outcome::Reformatted(done, failed, tasks, root.to_path_buf())
            } else {
                Outcome::ReformatLsp(Box::new(CommitLspBatch {
                    jobs: lsp_jobs,
                    done,
                    failed,
                    tasks,
                    root: root.to_path_buf(),
                    staging,
                }))
            };
            let _ = sender.send(outcome);
        });
        true
    }

    /// 接管后台 CLI 阶段交回的 LSP 格式化队列。
    pub(super) fn reformat_lsp_start(&mut self, batch: CommitLspBatch) {
        if self.git.root.as_deref() != Some(batch.root.as_path()) {
            return;
        }
        self.git.commit.lsp_reformat = Some(CommitLspState {
            pending: batch.jobs.into(),
            current: None,
            ready_to_write: Vec::new(),
            done: batch.done,
            failed: batch.failed,
            tasks: batch.tasks,
            root: batch.root,
            staging: batch.staging,
        });
        self.advance_commit_lsp_reformat();
    }

    fn advance_commit_lsp_reformat(&mut self) {
        loop {
            let Some(job) = self
                .git
                .commit
                .lsp_reformat
                .as_mut()
                .and_then(|s| s.pending.pop_front())
            else {
                self.finish_commit_lsp_reformat();
                return;
            };
            let sent = winc_editor::shell::lsp_uri(&job.path).and_then(|uri| {
                let language_id = winc_lsp::language_id(job.language_id, &job.path).to_owned();
                let fix_touched = job.fix_touched;
                let expected = job.rope.clone();
                let options = winc_lsp::Formatting {
                    range: None,
                    tab_size: job.tab_width,
                    insert_spaces: matches!(job.indent, Indent::Spaces(_)),
                };
                self.commit_lsp_format_send(
                    &job.key,
                    uri.clone(),
                    language_id,
                    job.rope.clone(),
                    options,
                    |doc| {
                        !fix_touched
                            && doc
                                .and_then(|d| d.text().rope())
                                .is_some_and(|rope| *rope == expected)
                    },
                )
                .map(|(wake, request_id, encoding, temp_open)| InFlightLspJob {
                    job,
                    wake,
                    request_id,
                    uri,
                    encoding,
                    temp_open,
                })
            });
            let Some(state) = self.git.commit.lsp_reformat.as_mut() else {
                return;
            };
            let Some(current) = sent else {
                state.failed += 1;
                continue;
            };
            state.current = Some(current);
            return;
        }
    }

    /// 应答 `(wake, id)` 是否属于正在进行的提交前 LSP 格式化。
    pub(in crate::app) fn commit_reformat_owns_lsp(&self, wake: u64, id: RequestId) -> bool {
        self.git
            .commit
            .lsp_reformat
            .as_ref()
            .and_then(|state| state.current.as_ref())
            .is_some_and(|current| current.wake == wake && current.request_id == id)
    }

    /// 处理提交前 LSP 格式化的应答。
    pub(in crate::app) fn commit_reformat_lsp_answered(
        &mut self,
        wake: u64,
        id: RequestId,
        result: Result<Response, RequestError>,
    ) {
        let Some(state) = self.git.commit.lsp_reformat.as_mut() else {
            return;
        };
        let Some(mut current) = state.current.take() else {
            return;
        };
        if current.wake != wake || current.request_id != id {
            state.current = Some(current);
            return;
        }
        let temp_open = current.temp_open;
        let key = current.job.key.clone();
        let uri = current.uri.clone();
        let root_matches = self.git.root.as_deref() == Some(state.root.as_path());
        if temp_open {
            self.commit_lsp_format_close(&key, current.wake, &uri);
        }
        if !root_matches {
            self.git.commit.lsp_reformat = None;
            return;
        }
        if let Some(state) = self.git.commit.lsp_reformat.as_mut() {
            match result {
                Ok(Response::Interactive(InteractiveResponse::Format(edits))) => {
                    if let Some(changes) = crate::app::lsp::edits::changes(
                        &current.job.rope,
                        current.encoding,
                        current.job.line_ending,
                        edits,
                    ) {
                        for change in &changes {
                            change.apply(&mut current.job.rope);
                        }
                        if !changes.is_empty() || current.job.fix_touched {
                            state.ready_to_write.push(current.job);
                        }
                    } else {
                        state.failed += 1;
                    }
                }
                _ => state.failed += 1,
            }
        }
        self.advance_commit_lsp_reformat();
    }

    /// 正在执行提交前 LSP 格式化的服务器断开时记为失败并推进队列。
    pub(in crate::app) fn commit_reformat_lsp_detached(&mut self, key: &ServerKey) {
        let Some(state) = self.git.commit.lsp_reformat.as_mut() else {
            return;
        };
        if self.git.root.as_deref() != Some(state.root.as_path()) {
            self.git.commit.lsp_reformat = None;
            return;
        }
        if !state
            .current
            .as_ref()
            .is_some_and(|current| current.job.key == *key)
        {
            return;
        }
        state.current = None;
        state.failed += 1;
        self.advance_commit_lsp_reformat();
    }

    fn finish_commit_lsp_reformat(&mut self) {
        let Some(state) = self.git.commit.lsp_reformat.take() else {
            return;
        };
        if state.ready_to_write.is_empty() {
            self.reformatted(state.done, state.failed, &state.tasks, &state.root);
            return;
        }
        let sender = self.git.commit.results.0.clone();
        self.run_git_job(move |git, _| {
            let mut changed: Vec<(PathBuf, PathBuf)> = Vec::new();
            let mut write_failed = 0;
            for job in state.ready_to_write {
                if save_reformatted_file(&job.path, job.original_text.as_bytes(), &job.rope) {
                    changed.push((job.path, job.repo));
                } else {
                    write_failed += 1;
                }
            }
            let restage_failed = if state.staging
                && let Ok(git) = git
            {
                restage_by_repo(git, &changed)
            } else {
                0
            };
            write_failed += restage_failed;
            let written = changed.len().saturating_sub(restage_failed);
            let outcome = Outcome::Reformatted(
                state.done + written,
                state.failed + write_failed,
                state.tasks,
                state.root,
            );
            let _ = sender.send(outcome);
        });
    }

    /// 提交前的整理做完了：说明整理了 `count` 个文件、`failed` 个没能整理而照原样提交，随后提交；
    /// `tasks` 是做了的几步（修复、格式化），说明中写明。
    pub(super) fn reformatted(&mut self, count: usize, failed: usize, tasks: &[Task], root: &Path) {
        // 换过仓库：进行中的提交和推送的意图属于当前仓库，不改动。
        if self.git.root.as_deref() != Some(root) {
            return;
        }
        self.git.commit.busy = false;
        // 用提示而不是状态栏：状态栏随后会换成提交完成的消息。
        let (fix, format) = (tasks.contains(&Task::Fix), tasks.contains(&Task::Format));
        if failed > 0 {
            let message = match (fix, format) {
                (true, true) => t!("git-commit-fix-reformat-failed", count = failed),
                (true, false) => t!("git-commit-fix-failed", count = failed),
                _ => t!("git-commit-reformat-failed", count = failed),
            };
            self.notify(NoticeKind::Warning, message);
        } else if count > 0 {
            let message = match (fix, format) {
                (true, true) => t!("git-commit-fixed-reformatted", count = count),
                (true, false) => t!("git-commit-fixed", count = count),
                _ => t!("git-commit-reformatted", count = count),
            };
            self.notify(NoticeKind::Done, message);
        }
        self.git.commit.reformat_passed = true;
        self.git_commit_resumed();
    }

    /// 打开或关闭提交前格式化（提交按钮的菜单）。
    pub(super) fn toggle_reformat(&mut self) {
        self.update_state(move |state| state.commit_reformat = !state.commit_reformat);
    }

    /// 打开或关闭提交前修复（提交按钮的菜单）。
    pub(super) fn toggle_commit_fix(&mut self) {
        self.update_state(move |state| state.commit_fix = !state.commit_fix);
    }
}

/// 整理期间文件未被外部修改时，经临时文件写回整理后的内容。
fn save_reformatted_file(path: &Path, original: &[u8], rope: &Rope) -> bool {
    if !winc_backend::fs::read(path).is_ok_and(|now| now == original) {
        return false;
    }
    let options = winc_backend::fs::SaveOptions {
        in_memory: true,
        ..Default::default()
    };
    winc_backend::fs::save(path, &options, |out| rope.write_to(out)).is_ok()
}

/// 暂存区视图提交的是暂存区：整理过的文件在各自的仓库里重新暂存，返回重新暂存失败的文件数。
fn restage_by_repo(git: &winc_editor::git::Git, changed: &[(PathBuf, PathBuf)]) -> usize {
    let mut repos: Vec<&PathBuf> = changed.iter().map(|(_, r)| r).collect();
    repos.sort();
    repos.dedup();
    let mut failed = 0;
    for repo in repos {
        let files: Vec<PathBuf> = (changed.iter())
            .filter(|(_, r)| r == repo)
            .map(|(p, _)| p.clone())
            .collect();
        // 没能重新暂存：整理过的内容留在工作区，提交的仍是原来暂存的。
        if git.stage(repo, &files).is_err() {
            failed += files.len();
        }
    }
    failed
}
