//! 外部文件临时项目工作区（仅在挂载自定义外壳如 `winc-ade` 时启用）。
//!
//! 拖入窗口或通过命令行 / 右键「打开方式」打开外部文件时，将当前项目工作树的 `Editor`
//! 停放到内存中，换入独立的无根目录临时 `Editor` 专用于编辑外部文件：
//! - 不写入 `state.json` 的经典会话与最近文件；
//! - 不污染当前项目的标签列表与 Git 仓库状态；
//! - 切回普通项目工作树时保留未保存的外部文件标签，可再次切换回来；
//! - 关闭临时项目或单个外部文件标签时复用标准关闭保存提示，绝不静默丢弃未保存修改。

use std::path::{Path, PathBuf};

use super::*;

/// 外部文件临时项目工作区在宿主 `App` 内的隔离状态。
#[derive(Default)]
pub(crate) struct ShellExternalState {
    /// 当前 `self.editor` 是否正在承载外部文件临时项目。
    pub(crate) active: bool,
    /// 进入临时项目前正在打开的工作树根目录（若有）。
    pub(crate) previous_root: Option<PathBuf>,
    /// 临时项目激活期间停放的普通项目 `Editor`。
    pub(crate) parked_project_editor: Option<Editor>,
    /// 切回普通项目期间停放的外部文件临时项目 `Editor`。
    pub(crate) parked_external_editor: Option<Editor>,
    /// 启动命令行传入、等待窗口恢复后通知外壳的外部文件列表。
    pub(crate) launch_files: Vec<PathBuf>,
}

/// 比较两个外部文件路径是否指向同一文件（Windows 下忽略大小写与分隔符差异）。
pub(crate) fn same_external_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(windows)]
    {
        let norm = |p: &Path| {
            p.to_string_lossy()
                .replace('/', "\\")
                .trim_start_matches(r"\\?\")
                .to_ascii_lowercase()
        };
        norm(a) == norm(b)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

impl App {
    /// 切换 `self.editor` 实例前清理与旧文档强绑定的瞬态缓存。
    fn clear_editor_caches_for_external_swap(&mut self) {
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
        self.tabs.scroll = 0.0;
        self.retain_preview_tabs(|_| false);
        self.startup_file = None;
    }

    /// 收集当前临时项目编辑器中的所有已打开文件路径。
    pub(in crate::app) fn external_editor_paths(&self) -> Vec<PathBuf> {
        let editor = if self.shell_external.active {
            Some(&self.editor)
        } else {
            self.shell_external.parked_external_editor.as_ref()
        };
        let Some(editor) = editor else {
            return Vec::new();
        };
        editor
            .documents
            .iter()
            .filter_map(|doc| doc.path.clone())
            .collect()
    }

    /// 将宿主当前的外部文件列表同步到外壳导航栏。
    pub(in crate::app) fn sync_shell_external_files(&mut self) {
        if self.shell.is_none() || !self.shell_external.active {
            return;
        }
        let open = self.external_editor_paths();
        self.with_shell(|shell, ctx| shell.on_external_files_synced(ctx, &open));
    }

    /// 创建或复用临时项目工作区，并在纯编辑器模式中打开 `paths`。
    pub(crate) fn enter_shell_external_workspace(&mut self, paths: &[PathBuf]) {
        if self.shell.is_none() {
            return;
        }
        let files: Vec<PathBuf> = paths
            .iter()
            .filter(|p| !self.is_folder(p))
            .map(|p| crate::instance::absolute(p))
            .collect();
        if !files.is_empty() || self.shell_external.parked_external_editor.is_some() {
            self.swap_in_shell_external_editor();
        } else if !self.shell_external.active {
            return;
        }
        self.editor.set_all_locked(false);
        for path in &files {
            self.open_path_or_new(path);
        }
        self.set_focus(Focus::Editor);
        self.reset_blink();
        let notify = if files.is_empty() {
            self.external_editor_paths()
        } else {
            files
        };
        self.with_shell(|shell, ctx| shell.on_external_files_opened(ctx, &notify));
        self.refresh_shell_meta((self.layout.window.w, self.layout.window.h));
        self.apply_shell_layout();
        self.relayout();
        self.request_redraw();
    }

    /// 若尚未处于外部临时项目态，则停放当前项目 `Editor` 并换入外部临时项目 `Editor`。
    fn swap_in_shell_external_editor(&mut self) {
        if self.shell_external.active {
            return;
        }
        self.auto_save_active();
        self.clear_editor_caches_for_external_swap();
        self.shell_external.previous_root = self.editor.root().map(Path::to_path_buf);
        let prev_editor = std::mem::take(&mut self.editor);
        self.shell_external.parked_project_editor = Some(prev_editor);
        let mut ext_editor = self
            .shell_external
            .parked_external_editor
            .take()
            .unwrap_or_default();
        ext_editor.tab_width = self.config.tab_width.unwrap_or(ext_editor.tab_width);
        ext_editor.set_indent_defaults(self.config.insert_spaces, self.config.tab_width);
        ext_editor.set_align_columns(self.config.align_columns != Some(false));
        ext_editor.set_render_controls(self.render_control_characters());
        self.editor = ext_editor;
        self.shell_external.active = true;
    }

    /// 退出外部临时项目态并恢复此前停放的项目 `Editor`。
    ///
    /// `discard` 为 `true` 时丢弃临时项目编辑器；为 `false` 时保留其标签以便再次切回。
    pub(crate) fn leave_shell_external_workspace(&mut self, discard: bool) {
        if !self.shell_external.active {
            if discard {
                self.shell_external.parked_external_editor = None;
            }
            return;
        }
        self.auto_save_active();
        self.clear_editor_caches_for_external_swap();
        let prev_ext = std::mem::take(&mut self.editor);
        if discard {
            self.shell_external.parked_external_editor = None;
        } else {
            self.shell_external.parked_external_editor = Some(prev_ext);
        }
        self.editor = self
            .shell_external
            .parked_project_editor
            .take()
            .unwrap_or_default();
        self.shell_external.active = false;
        self.load_active_in_background();
        self.reset_blink();
        self.refresh_shell_meta((self.layout.window.w, self.layout.window.h));
        self.apply_shell_layout();
        self.relayout();
        self.request_redraw();
    }

    /// 执行外壳发来的外部文件临时项目动作。
    pub(in crate::app) fn run_shell_external_action(
        &mut self,
        action: crate::shell::ShellExternalAction,
    ) {
        match action {
            crate::shell::ShellExternalAction::Activate => {
                self.enter_shell_external_workspace(&[]);
            }
            crate::shell::ShellExternalAction::Leave { discard } => {
                if !discard {
                    self.leave_shell_external_workspace(false);
                    return;
                }
                if !self.shell_external.active {
                    let has_dirty = self
                        .shell_external
                        .parked_external_editor
                        .as_ref()
                        .is_some_and(|ed| ed.documents.iter().any(|d| d.is_dirty()));
                    if has_dirty {
                        self.enter_shell_external_workspace(&[]);
                        let ids: Vec<DocumentId> =
                            self.editor.documents.iter().map(|d| d.id).collect();
                        self.close_tabs(ids);
                    } else {
                        self.shell_external.parked_external_editor = None;
                        self.with_shell(|shell, ctx| shell.on_external_files_synced(ctx, &[]));
                    }
                    return;
                }
                let ids: Vec<DocumentId> = self.editor.documents.iter().map(|d| d.id).collect();
                if ids.is_empty() {
                    self.leave_shell_external_workspace(true);
                } else {
                    self.close_tabs(ids);
                }
            }
            crate::shell::ShellExternalAction::CloseFile(path) => {
                if !self.shell_external.active {
                    let dirty = self
                        .shell_external
                        .parked_external_editor
                        .as_ref()
                        .is_some_and(|ed| {
                            ed.documents.iter().any(|d| {
                                d.is_dirty()
                                    && d.path
                                        .as_deref()
                                        .is_some_and(|p| same_external_path(p, &path))
                            })
                        });
                    if dirty {
                        self.enter_shell_external_workspace(&[]);
                    } else if let Some(ed) = self.shell_external.parked_external_editor.as_mut() {
                        let ids: Vec<DocumentId> = ed
                            .documents
                            .iter()
                            .filter(|d| {
                                d.path
                                    .as_deref()
                                    .is_some_and(|p| same_external_path(p, &path))
                            })
                            .map(|d| d.id)
                            .collect();
                        for id in ids {
                            if let Some(pos) = ed.documents.iter().position(|d| d.id == id) {
                                ed.close(pos);
                            }
                        }
                        if ed.documents.is_empty() {
                            self.shell_external.parked_external_editor = None;
                        }
                        let open = self.external_editor_paths();
                        self.with_shell(|shell, ctx| shell.on_external_files_synced(ctx, &open));
                        self.request_redraw();
                        return;
                    } else {
                        return;
                    }
                }
                let ids: Vec<DocumentId> = self
                    .editor
                    .documents
                    .iter()
                    .filter(|d| {
                        d.path
                            .as_deref()
                            .is_some_and(|p| same_external_path(p, &path))
                    })
                    .map(|d| d.id)
                    .collect();
                if !ids.is_empty() {
                    self.close_tabs(ids);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::shell::{FrameMeta, HostContext, ShellExternalAction, ShellHost};

    #[derive(Default)]
    struct Recorded {
        opened: Vec<Vec<PathBuf>>,
        synced: Vec<Vec<PathBuf>>,
        review_empty: usize,
    }

    struct TestShell {
        data: Rc<RefCell<Recorded>>,
        external_active: bool,
    }

    impl ShellHost for TestShell {
        fn frame_meta(&self, _: (f32, f32)) -> FrameMeta {
            if self.external_active {
                FrameMeta {
                    editor_rect: Some(Rect::new(220.0, 8.0, 900.0, 700.0)),
                    ..Default::default()
                }
            } else {
                FrameMeta {
                    agent_rect: Some(Rect::new(220.0, 8.0, 620.0, 700.0)),
                    tools_rect: Some(Rect::new(846.0, 8.0, 280.0, 700.0)),
                    ..Default::default()
                }
            }
        }

        fn on_external_files_opened(&mut self, _: &mut HostContext<'_>, paths: &[PathBuf]) {
            self.external_active = true;
            self.data.borrow_mut().opened.push(paths.to_vec());
        }

        fn on_external_files_synced(&mut self, _: &mut HostContext<'_>, paths: &[PathBuf]) {
            self.data.borrow_mut().synced.push(paths.to_vec());
        }

        fn on_review_empty(&mut self, ctx: &mut HostContext<'_>) {
            self.external_active = false;
            self.data.borrow_mut().review_empty += 1;
            ctx.actions.external_action = Some(ShellExternalAction::Leave { discard: true });
        }
    }

    fn make_shell_app(project_dir: &Path) -> (App, Rc<RefCell<Recorded>>) {
        let mut editor = Editor::default();
        editor.open_folder(project_dir).unwrap();
        let proj_file = project_dir.join("main.rs");
        std::fs::write(&proj_file, "fn main() {}\n").unwrap();
        editor.open_tab(&proj_file);
        let config = winc_config::Config {
            auto_save: Some(winc_config::AutoSave::Off),
            ..Default::default()
        };
        let mut app = App::for_test_with(editor, config, |set| {
            let preload = cpui_render::FontPreload::new(set).unwrap();
            crate::app::font_system_from_preload(preload)
        });
        app.layout.window = Rect::new(0.0, 0.0, 1200.0, 760.0);
        let data = Rc::new(RefCell::new(Recorded::default()));
        app.shell = Some(Box::new(TestShell {
            data: Rc::clone(&data),
            external_active: false,
        }));
        app.refresh_shell_meta((1200.0, 760.0));
        (app, data)
    }

    #[test]
    fn external_workspace_isolates_editor_from_project_and_restores_on_leave() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let ext_file = dir.path().join("outside.txt");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(&ext_file, "hello external").unwrap();

        let (mut app, data) = make_shell_app(&project);
        assert_eq!(app.editor.root(), Some(project.as_path()));
        assert_eq!(app.editor.documents.len(), 1);

        // 拖入外部文件后切入临时项目编辑器，原项目标签被隔离停放。
        app.drop_file_at(&ext_file, 100.0, 100.0);
        assert!(app.shell_external.active);
        assert!(app.editor.root().is_none());
        assert_eq!(app.editor.documents.len(), 1);
        assert_eq!(app.editor.documents[0].path.as_deref(), Some(ext_file.as_path()));
        assert!(!app.editor.all_locked());
        assert_eq!(data.borrow().opened.len(), 1);

        // 暂存退出后恢复原项目编辑器，外部文件保留在 parked 中。
        app.leave_shell_external_workspace(false);
        assert!(!app.shell_external.active);
        assert_eq!(app.editor.root(), Some(project.as_path()));
        assert_eq!(
            app.editor.documents[0].path.as_deref(),
            Some(project.join("main.rs").as_path())
        );
        assert!(app.shell_external.parked_external_editor.is_some());

        // 再次激活时恢复原外部文件标签，关闭最后一个标签后清空临时项目并回到原项目。
        app.run_shell_external_action(ShellExternalAction::Activate);
        assert!(app.shell_external.active);
        assert_eq!(app.editor.documents[0].path.as_deref(), Some(ext_file.as_path()));

        let id = app.editor.documents[0].id;
        app.close_tabs(vec![id]);
        assert!(!app.shell_external.active);
        assert!(app.shell_external.parked_external_editor.is_none());
        assert_eq!(app.editor.root(), Some(project.as_path()));
        assert_eq!(data.borrow().review_empty, 1);
        assert_eq!(data.borrow().synced.last().map(Vec::as_slice), Some(&[][..]));
    }

    #[test]
    fn open_files_in_shell_mode_enters_external_editor() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let ext_file = dir.path().join("opened_by_cli.md");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(&ext_file, "# Title\n").unwrap();

        let (mut app, data) = make_shell_app(&project);
        app.open_files(&[crate::cli::Target::path(ext_file.clone())]);

        assert!(app.shell_external.active);
        assert!(app.editor.root().is_none());
        assert_eq!(app.editor.documents.len(), 1);
        assert_eq!(app.editor.documents[0].path.as_deref(), Some(ext_file.as_path()));
        assert_eq!(data.borrow().opened.last(), Some(&vec![ext_file]));
    }
}
