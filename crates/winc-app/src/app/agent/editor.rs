//! Editor context and local file navigation for the Codex panel.

use std::path::{Component, Path};
use std::rc::Rc;

use super::*;

const MAX_CHANGES: usize = 256;
const MAX_TURN_CHANGES: usize = 64;

pub(crate) struct Attachment {
    path: String,
    first: usize,
    last: usize,
    text: String,
    dirty: bool,
    selection: bool,
    context_label: Option<String>,
}

impl Attachment {
    pub(super) fn new(
        path: String,
        first: usize,
        last: usize,
        text: String,
        dirty: bool,
        selection: bool,
    ) -> Self {
        Self {
            path,
            first,
            last,
            text,
            dirty,
            selection,
            context_label: None,
        }
    }

    pub(super) fn follow_up(turn: &TurnKey, text: String) -> Self {
        let mut attachment = Self::new(
            format!("follow-up:{}:{}", turn.session, turn.turn),
            0,
            0,
            text,
            false,
            false,
        );
        attachment.context_label = Some(t!("agent-follow-up-context").into());
        attachment
    }

    pub(super) fn key(&self) -> (&str, usize, usize) {
        (&self.path, self.first, self.last)
    }

    pub(crate) fn label(&self) -> String {
        if let Some(label) = &self.context_label {
            return label.clone();
        }
        let name = Path::new(&self.path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&self.path);
        self.format_with_name(name)
    }

    pub(crate) fn label_with_disambiguation(&self, all: &[Rc<Self>]) -> String {
        if self.context_label.is_some() {
            return self.label();
        }
        let my_name = Path::new(&self.path).file_name().and_then(|n| n.to_str());
        let duplicate = my_name.is_some_and(|name| {
            all.iter()
                .filter(|other| {
                    Path::new(&other.path).file_name().and_then(|n| n.to_str()) == Some(name)
                })
                .count()
                > 1
        });
        if duplicate
            && let Some(parent) = Path::new(&self.path)
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
            && let Some(name) = my_name
        {
            return self.format_with_name(&format!("{parent}/{name}"));
        }
        self.label()
    }

    fn format_with_name(&self, name: &str) -> String {
        if self.selection {
            if self.first == self.last {
                format!("{name}:{}", self.first)
            } else {
                format!("{name}:{}-{}", self.first, self.last)
            }
        } else {
            name.to_owned()
        }
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    pub(super) fn append_to(&self, prompt: &mut String) {
        use std::fmt::Write;
        if self.context_label.is_some() {
            let _ = write!(prompt, "\n\n{}", self.text);
            return;
        }
        let source = if self.dirty {
            "unsaved editor buffer"
        } else {
            "editor buffer"
        };
        let _ = write!(
            prompt,
            "\n\nEditor context: {}:{}–{} ({source}, {} UTF-8 bytes)\n{}",
            self.path,
            self.first,
            self.last,
            self.text.len(),
            self.text,
        );
    }
}

/// A project-local path reference in an agent response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    path: PathBuf,
    line: Option<usize>,
    column: Option<usize>,
}

impl Link {
    pub(crate) fn path_str(&self) -> std::borrow::Cow<'_, str> {
        self.path.to_string_lossy()
    }

    pub(crate) fn from_path(path: PathBuf) -> Self {
        Self {
            path,
            line: None,
            column: None,
        }
    }

    pub(crate) fn parse(raw: &str, explicit: bool) -> Option<Self> {
        let raw = raw.trim_matches(|c: char| c.is_whitespace() || "\u{60}[]()<>,;\"'".contains(c));
        let raw = if let Some(url) = raw.strip_prefix("file://") {
            if !url.starts_with('/') {
                return None;
            }
            url
        } else {
            raw
        };
        if raw.is_empty() || raw.contains("://") || raw.starts_with('#') || raw.len() > 4096 {
            return None;
        }
        let (raw, anchor) = raw.split_once('#').map_or((raw, None), |(path, anchor)| {
            let line = anchor
                .strip_prefix('L')
                .and_then(|anchor| anchor.split('-').next())
                .and_then(|line| line.parse::<usize>().ok());
            (path, line)
        });
        let numeric_suffix = |value: &str| {
            let (left, right) = value.rsplit_once(':')?;
            Some((left.len(), right.parse::<usize>().ok()?.checked_sub(1)?))
        };
        let (mut path, mut line, mut column) = (raw, anchor.and_then(|at| at.checked_sub(1)), None);
        if line.is_none()
            && let Some((len, at)) = numeric_suffix(raw)
        {
            path = &raw[..len];
            line = Some(at);
            if let Some((len, at)) = numeric_suffix(path) {
                path = &path[..len];
                column = line;
                line = Some(at);
            }
        }
        if !explicit && line.is_none() && !path.contains(['/', '\\']) {
            return None;
        }
        let decoded = crate::app::preview::markdown::percent_decode(path);
        let decoded = strip_windows_url_slash(&decoded);
        let path = PathBuf::from(decoded.trim_end_matches('.'));
        (!path.as_os_str().is_empty()).then_some(Self { path, line, column })
    }
}

/// 去掉 Windows 盘符 URL 路径前多余的前导斜杠（如 `/G:/foo`、`file:///G:/foo` 解码后）。
fn strip_windows_url_slash(path: &str) -> &str {
    let bytes = path.as_bytes();
    if bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
        && bytes.get(3).is_none_or(|&b| b == b'/' || b == b'\\')
    {
        &path[1..]
    } else {
        path
    }
}

/// 解析 Agent 内容区中的文件链接：
/// - 相对路径严格限制在当前项目 `root` 内（拒绝 `..` 逃逸）；
/// - 绝对本机路径允许直接审阅外部文件（拒绝远端、网络/设备路径及 `..` 跳转）。
pub(super) fn resolve_agent_link_path(root: &Path, path: &Path) -> Option<PathBuf> {
    let text = path.to_string_lossy();
    if winc_backend::is_remote(path) || winc_backend::names_host(&text) {
        return None;
    }
    if path.is_absolute() {
        if path.components().any(|c| c == Component::ParentDir) {
            return None;
        }
        return Some(path.to_path_buf());
    }
    project_path(root, path)
}

pub(super) fn project_path(root: &Path, path: &Path) -> Option<PathBuf> {
    let full = root.join(path);
    let relative = full.strip_prefix(root).ok()?;
    if relative.as_os_str().is_empty()
        || relative.components().any(|c| c == Component::ParentDir)
        || winc_backend::is_remote(&full)
    {
        return None;
    }
    Some(full)
}

fn attachment(doc: &winc_editor::Document, root: &Path, selection: bool) -> Option<Attachment> {
    let path = doc
        .path
        .as_ref()?
        .strip_prefix(root)
        .ok()?
        .to_str()?
        .to_owned();
    let rope = doc.text().rope()?;
    let (start, end) = if selection {
        (doc.selection.from(), doc.selection.to())
    } else {
        (0, rope.len_chars())
    };
    if start == end || rope.char_to_byte(end) - rope.char_to_byte(start) >= MAX_BODY {
        return None;
    }
    Some(Attachment::new(
        path,
        rope.char_to_line(start) + 1,
        rope.char_to_line(end - 1) + 1,
        rope.slice(start..end).to_string(),
        doc.is_dirty(),
        selection,
    ))
}

#[derive(Default)]
pub(crate) struct Change {
    pub(crate) reported: bool,
    pub(crate) stat: Option<LineChanges>,
}

impl Conversation {
    fn record_change(
        map: &mut BTreeMap<PathBuf, Change>,
        path: PathBuf,
        reported: bool,
        stat: Option<LineChanges>,
    ) {
        if let Some(current) = map.get_mut(&path) {
            current.reported |= reported;
            if let Some(stat) = stat {
                let total = current.stat.get_or_insert_default();
                total.added += stat.added;
                total.removed += stat.removed;
            }
        } else if map.len() < MAX_CHANGES {
            map.insert(path, Change { reported, stat });
        }
    }

    pub(super) fn note_change(
        &mut self,
        turn: &TurnKey,
        path: PathBuf,
        reported: bool,
        stat: Option<LineChanges>,
    ) {
        if self.change_turn.as_ref() != Some(turn) {
            self.change_turn = Some(turn.clone());
            self.changes.clear();
        }
        Self::record_change(&mut self.changes, path.clone(), reported, stat);
        self.note_turn_change(turn, path, reported, stat);
    }

    pub(super) fn note_turn_change(
        &mut self,
        turn: &TurnKey,
        path: PathBuf,
        reported: bool,
        stat: Option<LineChanges>,
    ) {
        let had_turn = self.turn_changes.contains_key(turn);
        let map = self.turn_changes.entry(turn.clone()).or_default();
        Self::record_change(map, path, reported, stat);
        if !had_turn {
            self.turn_change_order.push_back(turn.clone());
            while self.turn_change_order.len() > MAX_TURN_CHANGES {
                if let Some(old) = self.turn_change_order.pop_front() {
                    self.turn_changes.remove(&old);
                }
            }
        }
    }

    pub(super) fn store_checkpoint(&mut self, turn: TurnKey, checkpoint: revert::TurnCheckpoint) {
        let had_turn = self.turn_checkpoints.contains_key(&turn);
        self.turn_checkpoints.insert(turn.clone(), checkpoint);
        if !had_turn {
            self.turn_checkpoint_order.push_back(turn);
            while self.turn_checkpoint_order.len() > revert::MAX_TURN_CHECKPOINTS {
                if let Some(old) = self.turn_checkpoint_order.pop_front() {
                    self.turn_checkpoints.remove(&old);
                }
            }
        }
    }
}

impl App {
    pub(in crate::app) fn agent_attach(&mut self, selection: bool) {
        let attached = self
            .editor
            .workspace
            .as_ref()
            .filter(|ws| !winc_backend::is_remote(&ws.root))
            .and_then(|ws| {
                self.editor
                    .active()
                    .and_then(|doc| attachment(doc, &ws.root, selection))
            });
        let Some(attached) = attached else {
            self.flash(t!("agent-no-context"));
            return;
        };
        if !self.agent.as_ref().is_some_and(|panel| panel.shown) {
            self.toggle_agent();
        }
        if self.agent_project_matches()
            && let Some(panel) = &mut self.agent
        {
            panel.clear_history_focus();
            panel.push_attachment(attached);
            self.focus = Focus::Agent;
            self.request_redraw();
        }
    }

    pub(in crate::app) fn agent_workspace_changes(&mut self, paths: &[PathBuf]) {
        let Some(panel) = &mut self.agent else { return };
        let Some(root) = &panel.root else { return };
        if !panel.any_active() {
            return;
        }
        let paths: Vec<_> = paths
            .iter()
            .filter_map(|path| project_path(root, path))
            .collect();
        for (id, session) in &mut panel.conversations {
            if panel.follow_up.as_ref() != Some(id)
                && let Some(turn) = session.running.clone()
            {
                for path in &paths {
                    if path
                        .strip_prefix(root)
                        .is_ok_and(|name| !name.starts_with(".git"))
                    {
                        session.note_change(&turn, path.clone(), false, None);
                    }
                }
            }
        }
    }

    pub(in crate::app) fn agent_open_link(&mut self, link: Link, diff: bool) {
        let Some(root) = self.agent.as_ref().and_then(|panel| panel.root.clone()) else {
            return;
        };
        let Some(path) = resolve_agent_link_path(&root, &link.path) else {
            self.flash(t!("agent-invalid-path"));
            return;
        };
        // ADE 本地审阅路径直接同步校验，省去一次后台线程往返，确保点击后首帧立即切换审阅区。
        if self.shell.is_some() && !winc_backend::is_remote(&path) {
            self.finish_agent_link(root, secure_path(path), link, diff);
            return;
        }
        let Some(proxy) = self.link.proxy.clone() else {
            self.finish_agent_link(root, secure_path(path), link, diff);
            return;
        };
        winc_editor::background::spawn_blocking(move || {
            let _ = proxy.send_event(UserEvent::Agent(AgentEvent::Path(
                root,
                secure_path(path),
                link,
                diff,
            )));
        });
    }

    pub(in crate::app) fn agent_open_url(&mut self, url: String) {
        if let Err(error) = crate::system::open_url(&url) {
            self.flash(t!(
                "preview-markdown-link-open-failed",
                error = error.to_string()
            ));
        }
    }

    pub(in crate::app) fn finish_agent_link(
        &mut self,
        root: PathBuf,
        real: Option<PathBuf>,
        link: Link,
        diff: bool,
    ) {
        let matches_agent = self
            .agent
            .as_ref()
            .is_some_and(|panel| panel.root.as_deref() == Some(root.as_path()));
        if !matches_agent && self.editor.workspace.as_ref().map(|ws| &ws.root) != Some(&root) {
            let name = self
                .agent
                .as_ref()
                .map_or(t!("agent-title"), |panel| panel.backend.name());
            self.flash(t!("agent-project-changed", name = name));
            return;
        }
        let Some(path) = real.filter(|p| resolve_agent_link_path(&root, p).is_some()) else {
            self.flash(t!("agent-invalid-path"));
            return;
        };
        let in_project = project_path(&root, &path).is_some();
        if self.shell.is_some() {
            // ADE 审阅区每次只打开一个文件：打开新文件前关闭其它未修改的标签（保留未保存修改与同文件复用）。
            let stale_ids: Vec<_> = self
                .editor
                .documents
                .iter()
                .filter(|doc| {
                    !doc.is_dirty() && (diff || doc.path.as_deref() != Some(path.as_path()))
                })
                .map(|doc| doc.id)
                .collect();
            if !stale_ids.is_empty() {
                self.close_documents(&stale_ids);
            }
        }
        let open_as_diff = (diff && (in_project || self.repo_of(&path).is_some()))
            || (self.shell.is_some()
                && in_project
                && link.line.is_none()
                && self.repo_of(&path).is_some_and(|(repo_root, rel)| {
                    self.status_in(&repo_root, |s| s.entries.iter().any(|e| e.path == rel))
                        .unwrap_or(false)
                }));
        if open_as_diff {
            if self.shell.is_some() {
                if !self.open_changes_now(&path) {
                    if self.editor.documents.is_empty() {
                        self.notify_shell_review_empty();
                    }
                    return;
                }
            } else {
                self.fetch_changes(&path, super::super::git::Target::Open);
            }
        } else {
            let ade_mode = self.shell.is_some();
            self.preview_path_then(&path, move |app| {
                if ade_mode
                    && link.line.is_none()
                    && !app.state.preview_modes.contains_key("markdown")
                    && app.editor.active().is_some_and(|d| {
                        d.preview_kind() == Some(winc_editor::PreviewKind::Markdown)
                    })
                {
                    app.set_preview_mode(winc_editor::PreviewMode::Preview);
                }
                if let Some(line) = link.line {
                    if ade_mode
                        && app.editor.active().is_some_and(|d| {
                            matches!(
                                d.preview_mode(),
                                winc_editor::PreviewMode::Preview
                                    | winc_editor::PreviewMode::Visual
                            )
                        })
                    {
                        app.set_preview_mode(winc_editor::PreviewMode::Source);
                    }
                    app.go_to(line, link.column.unwrap_or(0), 0);
                }
            });
            if ade_mode {
                // ADE 打开审阅区时不暂缓首帧绘制，避免等磁盘读取把审阅区和标签一起拖延最多 100ms。
                self.disk.loads.since = None;
                self.disk.loads.held = false;
            }
        }
        if self.shell.is_some() {
            // 审阅标签秒显：直接同步标签列表并清空打开动画，避免首帧从 0 宽度展开和淡入。
            self.tabs.known = Some(self.editor.tabs().iter().map(|d| d.id).collect());
            self.tabs.opening.clear();
        }
        self.notify_shell_file_opened(crate::shell::ShellFileOpenSource::Agent);
    }
}

#[allow(
    clippy::disallowed_methods,
    reason = "agent links are restricted to the local project"
)]
fn secure_path(path: PathBuf) -> Option<PathBuf> {
    if let Ok(real) = winc_config::files::canonicalize(&path) {
        return (!real.is_dir()).then_some(real);
    }
    // A removed file still has a Git diff. Resolve the existing parent.
    let parent = winc_config::files::canonicalize(path.parent()?).ok()?;
    if path.symlink_metadata().is_ok() {
        return None;
    }
    Some(parent.join(path.file_name()?))
}

pub(super) fn reported_changes(root: &Path, item: &Item) -> Vec<(PathBuf, Option<LineChanges>)> {
    item.files
        .iter()
        .enumerate()
        .filter_map(|(i, path)| {
            Some((
                project_path(root, path)?,
                item.file_stats.get(i).copied().flatten(),
            ))
        })
        .collect()
}

pub(crate) fn reported_files(root: Option<&Path>, files: &[PathBuf]) -> Vec<PathBuf> {
    root.map_or_else(Vec::new, |root| {
        files
            .iter()
            .filter_map(|path| project_path(root, path))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_local_references_and_rejects_remote_urls_and_traversal() {
        let link = Link::parse("src/lib.rs:15:3", false).unwrap();
        assert_eq!(link.path, Path::new("src/lib.rs"));
        assert_eq!((link.line, link.column), (Some(14), Some(2)));
        let link = Link::parse("file:///winc/src/a%20b.rs#L23-L25", true).unwrap();
        assert_eq!(link.path, Path::new("/winc/src/a b.rs"));
        assert_eq!(link.line, Some(22));
        let link = Link::parse("/G:/code/Winc.worktrees/winc-ade/AGENTS.md", true).unwrap();
        assert_eq!(
            link.path,
            Path::new("G:/code/Winc.worktrees/winc-ade/AGENTS.md")
        );
        let link = Link::parse("file:///g%3A/code/a%20b.rs:5:2", true).unwrap();
        assert_eq!(link.path, Path::new("g:/code/a b.rs"));
        assert_eq!((link.line, link.column), (Some(4), Some(1)));
        assert!(Link::parse("https://example.org/src/lib.rs", true).is_none());
        assert!(Link::parse("file://host/winc/a", true).is_none());
        assert!(project_path(Path::new("/winc"), Path::new("../escape")).is_none());
        assert!(resolve_agent_link_path(Path::new("/winc"), Path::new("../escape")).is_none());
        assert!(resolve_agent_link_path(Path::new("/winc"), Path::new("//host/share/a")).is_none());
        assert!(
            resolve_agent_link_path(Path::new("/winc"), Path::new("/tmp/outside/../secret"))
                .is_none()
        );
        let abs_outside = if cfg!(windows) {
            Path::new("C:/tmp/outside.md")
        } else {
            Path::new("/tmp/outside.md")
        };
        assert_eq!(
            resolve_agent_link_path(Path::new("/winc"), abs_outside),
            Some(abs_outside.to_path_buf())
        );
        assert_eq!(
            resolve_agent_link_path(Path::new("/winc"), Path::new("src/main.rs")),
            Some(PathBuf::from("/winc/src/main.rs"))
        );
    }

    #[test]
    fn finish_agent_link_opens_external_local_file_in_review_pane() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let outside = dir.path().join("outside-note.md");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(&outside, "# External\nline 2\n").unwrap();

        let mut editor = winc_editor::Editor::default();
        editor.open_folder(&project).unwrap();
        let config = winc_config::Config {
            auto_save: Some(winc_config::AutoSave::Off),
            ..Default::default()
        };
        let mut app = App::for_test_with(editor, config, |set| {
            let preload = cpui_render::FontPreload::new(set).unwrap();
            crate::app::font_system_from_preload(preload)
        });
        let mut panel = Box::new(Panel::new());
        panel.root = Some(project.clone());
        panel.workspace_root = Some(project.clone());
        app.agent = Some(panel);

        app.finish_agent_link(
            project,
            secure_path(outside.clone()),
            Link::from_path(outside.clone()),
            false,
        );

        let opened = app.editor.active().and_then(|d| d.path.as_deref());
        assert_eq!(opened, secure_path(outside).as_deref());
    }
}
