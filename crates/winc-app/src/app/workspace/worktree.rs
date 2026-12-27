//! 文件视图中的工作区切换，以及同一窗口内各工作树的编辑现场。
//!
//! 工作区指当前 Git 仓库的一个 worktree。切换时不新开窗口，而是换入该工作树自己的编辑器、
//! 文件树界面、搜索条件和 Agent 面板；回到之前的工作树时恢复原来的标签、光标、滚动位置和
//! 会话。空闲的非活动 Agent 连接会释放，正在执行的连接继续运行并收下结果。

use std::path::{Path, PathBuf};

use winc_editor::git::Worktree;

use super::*;
use crate::app::Focus;
use crate::app::agent::{Hit, WorktreeAgentState};
use crate::app::diff::DiffState;
use winc_layout::SidebarView;

/// 列表中显示的一个工作树。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeItem {
    /// 工作树的根目录。
    pub path: PathBuf,
    /// 列表中的名字。
    pub label: String,
    /// 签出的分支或游离提交；裸工作树没有。
    pub head: Option<String>,
    /// 是否为主工作树。
    pub main: bool,
    /// 是否为当前工作区。
    pub current: bool,
    /// 该工作树保留的 Agent 状态。
    pub agent_state: WorktreeAgentState,
}

/// 切回工作树时恢复的轻量界面状态。
struct WorktreeUiState {
    sidebar_visible: bool,
    sidebar_view: SidebarView,
    tab_scroll: f32,
    tree_scroll: f32,
    tree_scroll_x: f32,
    diff: DiffState,
    outline: OutlineState,
    search_query: String,
    search_replace: String,
    search_include: String,
    search_exclude: String,
    search_case_sensitive: bool,
    search_whole_word: bool,
    search_regex: bool,
    search_include_ignored: bool,
    search_replace_open: bool,
    search_details_open: bool,
    search_scroll: f32,
}

/// 同一窗口内一个工作树保留的完整编辑现场。
pub(crate) struct WorktreeContext {
    editor: Editor,
    ui: WorktreeUiState,
}

impl App {
    /// 当前 Git 仓库的主工作区和全部已签出的工作树。
    ///
    /// `GitState::worktrees` 在只有一个工作树时为空，此时从当前目录补出唯一一项。失效或已经
    /// 移除的工作树不列出。不属于同一仓库的目录不会出现在结果中。
    pub(crate) fn worktree_items(&self) -> Vec<WorktreeItem> {
        let Some(current) = self.editor.root() else {
            return Vec::new();
        };
        let in_repository = self.git_enabled()
            && (self.git.shares_repository(current)
                || self.git.root.as_deref().is_some_and(|root| {
                    current.starts_with(root) || winc_editor::same_folder(root, current)
                }));
        if !in_repository {
            return Vec::new();
        }

        let listed: Vec<&Worktree> = self
            .git
            .worktrees
            .iter()
            .filter(|worktree| !worktree.prunable)
            .collect();
        if listed.is_empty() {
            let branch = (self.git.branches.iter())
                .find(|branch| !branch.remote && branch.current)
                .map(|branch| branch.name.clone());
            return vec![self.worktree_item(current, branch, true)];
        }

        let mut items: Vec<WorktreeItem> = listed
            .into_iter()
            .enumerate()
            .map(|(index, worktree)| {
                self.worktree_item(
                    &worktree.path,
                    worktree.branch().map(str::to_owned).or_else(|| {
                        worktree
                            .oid
                            .as_ref()
                            .map(|oid| oid.chars().take(7).collect())
                    }),
                    index == 0,
                )
            })
            .collect();
        if !items
            .iter()
            .any(|item| winc_editor::same_folder(&item.path, current))
        {
            items.push(self.worktree_item(current, None, false));
        }
        items
    }

    fn worktree_item(&self, path: &Path, head: Option<String>, main: bool) -> WorktreeItem {
        WorktreeItem {
            path: path.to_path_buf(),
            label: winc_editor::git::repo_name(path),
            head,
            main,
            current: self
                .editor
                .root()
                .is_some_and(|root| winc_editor::same_folder(root, path)),
            agent_state: self.agent_worktree_state(path),
        }
    }

    /// 当前窗口中已经打开的工作区：当前目录，加上切换过、仍保留着编辑现场或 Agent 现场的工作树。
    ///
    /// 仓库里存在但还没打开过的工作树只列在切换菜单里，不占用顶部标签；各工作树对应的是 Git 的
    /// worktree，而不是分支。
    pub(crate) fn workspace_tabs(&self) -> Vec<WorktreeItem> {
        self.worktree_items()
            .into_iter()
            .filter_map(|mut item| {
                let workspace = if item.current {
                    self.editor.workspace.as_ref()
                } else {
                    self.worktree_contexts
                        .iter()
                        .find(|(root, _)| winc_editor::same_folder(root, &item.path))
                        .and_then(|(_, context)| context.editor.workspace.as_ref())
                };
                if let Some(workspace) = workspace {
                    item.label.clone_from(&workspace.name);
                } else if !item.current
                    && !self
                        .worktree_agents
                        .keys()
                        .any(|root| winc_editor::same_folder(root, &item.path))
                {
                    return None;
                }
                if let Some(name) = self.state.workspace_tab_names.get(&item.path) {
                    item.label.clone_from(name);
                }
                Some(item)
            })
            .collect()
    }

    pub(in crate::app) fn ask_rename_workspace(&mut self, path: PathBuf) {
        let Some(item) = self
            .workspace_tabs()
            .into_iter()
            .find(|item| item.path == path)
        else {
            return;
        };
        let mut name = crate::app::TextField::default();
        name.set_text(&item.label);
        let kind = crate::app::git::form::FormKind::RenameWorkspace(path);
        self.show_form_dialog(kind, name, winc_layout::DialogPart::Branch);
    }

    pub(in crate::app) fn rename_workspace_tab(&mut self, path: PathBuf, name: String) {
        self.update_state(move |state| {
            if name.is_empty() {
                state.workspace_tab_names.remove(&path);
            } else {
                state.workspace_tab_names.insert(path, name);
            }
        });
        self.request_redraw();
    }

    /// 鼠标下的工作区标签（包括标签右端的关闭按钮）对应的工作树。
    pub(in crate::app) fn workspace_tab_at(&self, x: f32, y: f32) -> Option<PathBuf> {
        let panel = self.agent.as_deref().filter(|panel| panel.shown)?;
        (panel.hits.iter()).find_map(|(rect, hit)| {
            if !rect.contains(x, y) {
                return None;
            }
            match hit {
                Hit::WorkspaceTab(path) | Hit::CloseWorkspace(path) => Some(path.clone()),
                _ => None,
            }
        })
    }

    /// 关闭一个工作区标签：丢掉它保留的编辑现场和 Agent 现场，不改动磁盘上的工作树。
    ///
    /// 关的是当前工作区时换到另一个开着的；没有别的时收起 Agent 侧栏，目录本身继续开着。
    pub(in crate::app) fn close_workspace(&mut self, target: &Path) {
        let tabs = self.workspace_tabs();
        if !tabs
            .iter()
            .any(|item| winc_editor::same_folder(&item.path, target))
        {
            return;
        }
        let current = self
            .editor
            .root()
            .is_some_and(|root| winc_editor::same_folder(root, target));
        let next = tabs
            .into_iter()
            .find(|item| !winc_editor::same_folder(&item.path, target))
            .map(|item| item.path);
        if current {
            match next {
                Some(next) => self.switch_worktree(&next),
                None => {
                    if self.agent.as_deref().is_some_and(|panel| panel.shown) {
                        self.toggle_agent();
                    }
                }
            }
        }
        self.forget_workspace(target);
        self.relayout();
        self.request_redraw();
    }

    /// 关闭除 `target` 以外的全部工作区标签；`target` 不是当前工作区时先换过去。
    pub(in crate::app) fn close_other_workspaces(&mut self, target: &Path) {
        let others: Vec<PathBuf> = (self.workspace_tabs())
            .into_iter()
            .filter(|item| !winc_editor::same_folder(&item.path, target))
            .map(|item| item.path)
            .collect();
        if others.is_empty() {
            return;
        }
        if !self
            .editor
            .root()
            .is_some_and(|root| winc_editor::same_folder(root, target))
        {
            self.switch_worktree(target);
        }
        for path in &others {
            self.forget_workspace(path);
        }
        self.relayout();
        self.request_redraw();
    }

    /// 当前和暂存的工作区都可能有未落盘的修改。
    pub(in crate::app) fn workspace_unsaved(&self, path: &Path) -> bool {
        let editor = if self.editor.root() == Some(path) {
            Some(&self.editor)
        } else {
            self.worktree_contexts
                .get(path)
                .map(|context| &context.editor)
        };
        editor.is_some_and(|e| e.documents.iter().any(|d| d.is_dirty()))
    }

    /// 丢掉一个工作区为再次进入保留的编辑现场和 Agent 现场。
    pub(in crate::app) fn forget_workspace(&mut self, target: &Path) {
        self.worktree_contexts
            .retain(|root, _| !winc_editor::same_folder(root, target));
        self.worktree_agents
            .retain(|root, _| !winc_editor::same_folder(root, target));
    }

    /// 点击工作树后，在同一个窗口中换入它的完整现场。
    pub(in crate::app) fn switch_worktree(&mut self, target: &Path) {
        if self
            .editor
            .root()
            .is_some_and(|root| winc_editor::same_folder(root, target))
        {
            self.focus = Focus::Tree;
            return;
        }
        let retained = self
            .worktree_contexts
            .keys()
            .chain(self.worktree_agents.keys())
            .any(|root| winc_editor::same_folder(root, target));
        if !retained
            && !self
                .worktree_items()
                .iter()
                .any(|item| winc_editor::same_folder(&item.path, target))
        {
            return;
        }
        let Some(old_root) = self.editor.root().map(Path::to_path_buf) else {
            return;
        };

        // 文档失去焦点即自动保存；显式切换前再同步保存一次，确保换出后磁盘已是当前内容。
        let complete = !self.restoring_tabs();
        if complete {
            self.remember_session();
        }
        self.save_before_worktree_switch();
        let old_ui = self.worktree_ui_state();
        let old_agent = self.take_agent_context();
        let agent_template = old_agent.template();
        self.panels.sidebar.view = SidebarView::Files;
        self.panels.global.query.set_text("");
        self.close_all_terminal_tabs();
        self.set_terminal_open(false);
        self.disk.restoring = None;
        self.disk.loads = Default::default();
        self.caches.sticky_cache.clear();
        self.caches.wraps = Arc::default();
        self.caches.compares = Default::default();
        *self.caches.minimap.borrow_mut() = Default::default();
        self.caches.line_widths = ((winc_editor::DocumentId(0), 0, 0, 0), Default::default());
        self.caches.max_scroll_x = None;
        self.caches.ruler_cache = None;
        self.caches.highlight_pending = false;
        self.caches.brace_cache.clear();
        self.preview = Default::default();
        self.text_content_w = 0.0;
        self.retain_preview_tabs(|_| false);
        self.startup_file = None;
        let old_editor = std::mem::take(&mut self.editor);
        if complete {
            self.worktree_contexts.insert(
                old_root.clone(),
                WorktreeContext {
                    editor: old_editor,
                    ui: old_ui,
                },
            );
        }
        self.park_agent_context(old_root, old_agent);

        let target = target.to_path_buf();
        let restored = self.worktree_contexts.remove(&target);
        match restored {
            Some(context) => {
                self.editor = context.editor;
                self.folder_opened();
                self.restore_worktree_ui(context.ui);
                self.load_active_in_background();
                let terminal = self
                    .state
                    .session_for(&target)
                    .and_then(|session| session.terminal.clone());
                self.switch_terminal(terminal.as_ref());
            }
            None => self.open_folder_now(&target),
        }
        self.restore_agent_context(&target, agent_template);
        self.check_disk();
        self.focus = Focus::Tree;
        self.relayout();
        self.request_redraw();
    }

    fn worktree_ui_state(&mut self) -> WorktreeUiState {
        WorktreeUiState {
            sidebar_visible: self.panels.sidebar.visible,
            sidebar_view: self.panels.sidebar.view,
            tab_scroll: self.tabs.scroll,
            tree_scroll: self.panels.tree.scroll,
            tree_scroll_x: self.panels.tree.scroll_x,
            diff: std::mem::take(&mut self.diff),
            outline: std::mem::take(&mut self.panels.outline),
            search_query: self.panels.global.query.text().to_owned(),
            search_replace: self.panels.global.replace.text().to_owned(),
            search_include: self.panels.global.include.text().to_owned(),
            search_exclude: self.panels.global.exclude.text().to_owned(),
            search_case_sensitive: self.panels.global.case_sensitive,
            search_whole_word: self.panels.global.whole_word,
            search_regex: self.panels.global.regex,
            search_include_ignored: self.panels.global.include_ignored,
            search_replace_open: self.panels.global.replace_open,
            search_details_open: self.panels.global.details_open,
            search_scroll: self.panels.global.scroll,
        }
    }

    fn restore_worktree_ui(&mut self, ui: WorktreeUiState) {
        self.panels.sidebar.visible = ui.sidebar_visible;
        self.panels.sidebar.view = ui.sidebar_view;
        self.tabs.scroll = ui.tab_scroll;
        self.panels.tree.scroll = ui.tree_scroll;
        self.panels.tree.scroll_x = ui.tree_scroll_x;
        self.diff = ui.diff;
        self.panels.outline = ui.outline;
        self.panels.global.query.set_text(&ui.search_query);
        self.panels.global.replace.set_text(&ui.search_replace);
        self.panels.global.include.set_text(&ui.search_include);
        self.panels.global.exclude.set_text(&ui.search_exclude);
        self.panels.global.case_sensitive = ui.search_case_sensitive;
        self.panels.global.whole_word = ui.search_whole_word;
        self.panels.global.regex = ui.search_regex;
        self.panels.global.include_ignored = ui.search_include_ignored;
        self.panels.global.replace_open = ui.search_replace_open;
        self.panels.global.details_open = ui.search_details_open;
        self.panels.global.scroll = ui.search_scroll;
        if ui.sidebar_view == SidebarView::Search && !ui.search_query.is_empty() {
            self.run_global_search();
        }
    }
}
