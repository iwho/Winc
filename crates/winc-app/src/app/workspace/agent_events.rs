//! 工作区右栏「智能体」事件流面板的状态、数据构建与交互逻辑。

use std::path::{Component, Path, PathBuf};

use cpui_render::Rect;
use winc_agent::{ItemKind, LineChanges, TurnKey};
use winc_i18n::t;

use crate::app::{App, Focus};
use crate::shell::ShellFileOpenSource;

/// 事件流面板中一条事件的唯一键：`(turn_key, item_id, file_index)`。
pub(crate) type AgentEventKey = (TurnKey, String, usize);

/// 单条事件的类型载荷。
///
/// 未来可以在此扩展命令执行、读取文件、搜索等更多事件类型。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AgentStreamEventKind {
    /// 智能体编辑了某个文件。
    FileEdit {
        /// 用于在编辑器中打开的绝对路径（无法解析时保留原始路径）。
        path: PathBuf,
        /// 相对工作区根目录的展示路径。
        display: String,
        /// 文件名。
        name: String,
        /// 父目录展示文本（无父目录时为空）。
        dir: String,
        /// 后端上报的增删行数统计。
        stats: Option<LineChanges>,
    },
}

/// 事件流中的单条记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentStreamEvent {
    pub(crate) key: AgentEventKey,
    /// 实时收到事件时的本地 `(时, 分)`；历史恢复的轮次为 `None`。
    pub(crate) time: Option<(i32, i32)>,
    pub(crate) kind: AgentStreamEventKind,
}

/// 按会话轮次分组的事件列表。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentStreamTurn {
    /// 会话中从 1 开始的真实轮次序号。
    pub(crate) number: usize,
    pub(crate) key: TurnKey,
    /// 本轮用户消息首行摘要。
    pub(crate) prompt: String,
    /// 本轮涉及的去重文件数量。
    pub(crate) edited_file_count: usize,
    /// 本轮是否仍在运行中。
    pub(crate) running: bool,
    pub(crate) events: Vec<AgentStreamEvent>,
}

/// 绘制时构建的当前会话事件流快照。
#[derive(Clone, Debug, Default)]
pub(crate) struct AgentEventStream {
    pub(crate) has_session: bool,
    pub(crate) turns: Vec<AgentStreamTurn>,
    pub(crate) total_events: usize,
}

/// 侧栏「智能体」事件流面板的界面状态。
#[derive(Debug)]
pub(crate) struct AgentEventsState {
    pub(crate) scroll: f32,
    pub(crate) max_scroll: f32,
    pub(crate) follow_bottom: bool,
    pub(crate) selected: Option<AgentEventKey>,
    pub(crate) session_id: Option<String>,
    /// 绘制时记录的可点击事件行：`(row_rect, event_key, file_path, display_path)`。
    pub(crate) hits: Vec<(Rect, AgentEventKey, PathBuf, String)>,
    pub(crate) body: Rect,
    pub(crate) content_height: f32,
}

impl Default for AgentEventsState {
    fn default() -> Self {
        Self {
            scroll: 0.0,
            max_scroll: 0.0,
            follow_bottom: true,
            selected: None,
            session_id: None,
            hits: Vec::new(),
            body: Rect::default(),
            content_height: 0.0,
        }
    }
}

impl AgentEventsState {
    /// 切换会话时重置滚动和选中状态。
    pub(crate) fn sync_session(&mut self, session_id: Option<&str>) {
        if self.session_id.as_deref() != session_id {
            self.session_id = session_id.map(str::to_owned);
            self.scroll = 0.0;
            self.max_scroll = 0.0;
            self.follow_bottom = true;
            self.selected = None;
            self.hits.clear();
        }
    }

    pub(crate) fn clear_hits(&mut self) {
        self.hits.clear();
        self.body = Rect::default();
    }

    pub(crate) fn row_at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.body.contains(x, y) {
            return None;
        }
        self.hits.iter().position(|(rect, ..)| rect.contains(x, y))
    }

    pub(crate) fn set_scroll(&mut self, scroll: f32) {
        let clamped = scroll.clamp(0.0, self.max_scroll.max(0.0));
        self.scroll = clamped;
        self.follow_bottom = self.max_scroll <= 0.5 || clamped >= self.max_scroll - 2.0;
    }
}

/// 将用户消息压缩为单行摘要，供轮次标题展示。
fn summarize_prompt(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 去掉 Windows 扩展长度路径前缀（如 `\\?\G:\...`、`//?/G:/...`），保留 UNC 路径。
fn strip_verbatim_prefix(text: &str) -> &str {
    if let Some(rest) = text
        .strip_prefix("\\\\?\\")
        .or_else(|| text.strip_prefix("//?/"))
    {
        if rest.len() >= 4
            && (rest[..4].eq_ignore_ascii_case("UNC\\") || rest[..4].eq_ignore_ascii_case("UNC/"))
        {
            return text;
        }
        rest
    } else {
        text
    }
}

/// 去掉 Windows 盘符路径前多余的前导斜杠（如 `/G:/foo`、`///G:/foo`）。
fn strip_windows_drive_slash(text: &str) -> &str {
    let trimmed = text.trim_start_matches(['/', '\\']);
    let bytes = trimmed.as_bytes();
    if trimmed.len() < text.len()
        && bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes.get(2).is_none_or(|&b| b == b'/' || b == b'\\')
    {
        trimmed
    } else {
        text
    }
}

/// 对路径做词法规范化：折叠重复分隔符、消除 `.` 与可抵消的 `..`。
fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !out.has_root() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    if out.as_os_str().is_empty() {
        path.to_path_buf()
    } else {
        out
    }
}

/// 规范化后端上报的文件路径（兼容 `file://` URL、`\\?\` 前缀、Windows `/G:/...` 与 `.`/`..`）。
fn normalize_raw_path(raw: &Path) -> PathBuf {
    let text = raw.to_string_lossy();
    let stripped = if text.len() >= 7 && text[..7].eq_ignore_ascii_case("file://") {
        let rest = &text[7..];
        let rest = if rest.len() >= 9
            && rest[..9].eq_ignore_ascii_case("localhost")
            && matches!(rest.as_bytes().get(9), None | Some(b'/'))
        {
            &rest[9..]
        } else {
            rest
        };
        let decoded = crate::app::preview::markdown::percent_decode(rest);
        let cleaned = strip_windows_drive_slash(strip_verbatim_prefix(&decoded));
        cleaned.to_owned()
    } else {
        let cleaned = strip_windows_drive_slash(strip_verbatim_prefix(&text));
        if cleaned.len() == text.len() {
            return lexical_normalize(raw);
        }
        cleaned.to_owned()
    };
    lexical_normalize(&PathBuf::from(stripped))
}

/// 按根目录剥离路径前缀（Windows 下忽略斜杠方向与 ASCII 大小写差异）。
fn strip_root_prefix(path: &Path, root: &Path) -> Option<PathBuf> {
    if cfg!(windows) {
        let p = path.to_string_lossy().replace('\\', "/");
        let r = root.to_string_lossy().replace('\\', "/");
        let r = r.trim_end_matches('/');
        if r.is_empty()
            || p.len() <= r.len()
            || !p.is_char_boundary(r.len())
            || !p[..r.len()].eq_ignore_ascii_case(r)
        {
            return None;
        }
        let rest = p[r.len()..].strip_prefix('/')?;
        (!rest.is_empty()).then(|| PathBuf::from(rest))
    } else {
        path.strip_prefix(root).ok().map(Path::to_path_buf)
    }
}

/// 拆分展示路径为 `(绝对打开路径, 相对展示路径, 文件名, 父目录)`。
fn split_display_path(
    raw: &Path,
    base: Option<&Path>,
    root: Option<&Path>,
) -> (PathBuf, String, String, String) {
    let normalized = normalize_raw_path(raw);
    let resolved = if normalized.is_absolute() {
        normalized.clone()
    } else if let Some(b) = base {
        let joined = lexical_normalize(&b.join(&normalized));
        if winc_backend::is_remote(&joined) {
            normalized.clone()
        } else {
            joined
        }
    } else {
        normalized.clone()
    };
    let rel = root
        .and_then(|r| strip_root_prefix(&resolved, r))
        .or_else(|| base.and_then(|b| strip_root_prefix(&resolved, b)))
        .unwrap_or_else(|| normalized.clone());
    let display = rel.to_string_lossy().replace('\\', "/");
    let name = normalized
        .file_name()
        .or_else(|| rel.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| display.clone());
    let dir = rel
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .filter(|s| !s.is_empty() && s != ".")
        .unwrap_or_default();
    (resolved, display, name, dir)
}

/// 比较两个规范化文件路径是否指向同一文件（Windows 下忽略斜杠与 ASCII 大小写差异）。
fn same_file_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .replace('\\', "/")
            .eq_ignore_ascii_case(&b.to_string_lossy().replace('\\', "/"))
    } else {
        a == b
    }
}

/// 从当前活动会话的 transcript 中按轮次与时间顺序提取事件流。
///
/// 同一轮次内多次编辑同一文件时移除旧记录、保留最新事件，按每轮去重展示；
/// `edited_file_count` 统计该轮去重后的文件数量。
pub(crate) fn build_agent_event_stream<'a>(
    cards: impl Iterator<Item = &'a crate::app::agent::Card>,
    running_turn: Option<&TurnKey>,
    root: Option<&Path>,
) -> AgentEventStream {
    let mut turns: Vec<AgentStreamTurn> = Vec::new();
    let normalized_root = root.map(normalize_raw_path);

    for card in cards {
        let pos = match turns.iter().position(|t| t.key == card.turn) {
            Some(idx) => idx,
            None => {
                let idx = turns.len();
                turns.push(AgentStreamTurn {
                    number: idx + 1,
                    key: card.turn.clone(),
                    prompt: String::new(),
                    edited_file_count: 0,
                    running: running_turn == Some(&card.turn),
                    events: Vec::new(),
                });
                idx
            }
        };

        if card.item.kind == ItemKind::User && turns[pos].prompt.is_empty() {
            turns[pos].prompt = summarize_prompt(&card.item.text);
        }

        if card.item.kind == ItemKind::FileChange {
            let base = match (card.item.cwd.as_deref(), normalized_root.as_deref()) {
                (Some(cwd), Some(r)) => {
                    let norm_cwd = normalize_raw_path(cwd);
                    if norm_cwd.is_absolute() {
                        Some(norm_cwd)
                    } else {
                        Some(lexical_normalize(&r.join(norm_cwd)))
                    }
                }
                (Some(cwd), None) => Some(normalize_raw_path(cwd)),
                (None, r) => r.map(Path::to_path_buf),
            };
            for (file_idx, raw_path) in card.item.files.iter().enumerate() {
                let (path, display, name, dir) =
                    split_display_path(raw_path, base.as_deref(), normalized_root.as_deref());
                let stats = card.item.file_stats.get(file_idx).copied().flatten();
                turns[pos].events.retain(|e| {
                    let AgentStreamEventKind::FileEdit { path: existing, .. } = &e.kind;
                    !same_file_path(existing, &path)
                });
                turns[pos].events.push(AgentStreamEvent {
                    key: (card.turn.clone(), card.item.id.clone(), file_idx),
                    time: card.message_time,
                    kind: AgentStreamEventKind::FileEdit {
                        path,
                        display,
                        name,
                        dir,
                        stats,
                    },
                });
            }
            turns[pos].edited_file_count = turns[pos].events.len();
        }
    }

    // 只展示存在事件的轮次，但保留原始会话轮次编号。
    turns.retain(|t| !t.events.is_empty());
    let total_events = turns.iter().map(|t| t.events.len()).sum();

    AgentEventStream {
        has_session: true,
        turns,
        total_events,
    }
}

impl App {
    /// 右栏是否正在显示原生工作区「智能体」事件流面板。
    pub(crate) fn agent_events_shown(&self) -> bool {
        self.shell_meta.tools_agent_content
            && !self.shell_meta.tools_shell_content
            && !self.shell_meta.tools_terminal_content
            && self.layout.sidebar.right() > 0.0
    }

    /// 获取当前活动会话的事件流快照。
    pub(crate) fn current_agent_event_stream(&self) -> AgentEventStream {
        let Some(panel) = self.agent.as_deref() else {
            return AgentEventStream::default();
        };
        let Some(session_id) = panel.selected.as_deref() else {
            return AgentEventStream::default();
        };
        let Some(conv) = panel.conversations.get(session_id) else {
            return AgentEventStream::default();
        };
        let root = panel
            .root
            .as_deref()
            .or_else(|| {
                (!conv.session.cwd.as_os_str().is_empty()).then_some(conv.session.cwd.as_path())
            })
            .or(panel.workspace_root.as_deref())
            .or_else(|| self.editor.workspace.as_ref().map(|ws| ws.root.as_path()));
        build_agent_event_stream(conv.transcript.cards.iter(), conv.running.as_ref(), root)
    }

    /// 单击优先查看 Git 差异，双击同一行或没有差异时直接打开文件。
    pub(in crate::app) fn press_agent_event_row(&mut self, index: usize, count: u8) {
        let Some((_, key, path, display)) =
            self.panels.sidebar.agent_events.hits.get(index).cloned()
        else {
            return;
        };
        let double_click =
            count >= 2 && self.panels.sidebar.agent_events.selected.as_ref() == Some(&key);
        self.panels.sidebar.agent_events.selected = Some(key);
        self.request_redraw();
        let has_git_diff = !double_click
            && self.repo_of(&path).is_some_and(|(repo_root, rel)| {
                self.status_in(&repo_root, |s| s.entries.iter().any(|e| e.path == rel))
                    .unwrap_or(false)
            });
        let opened = if has_git_diff && self.open_changes_now(&path) {
            true
        } else if self.may_be_file(&path) {
            self.open_path(&path);
            true
        } else {
            false
        };
        if opened {
            if self.shell.is_some() {
                self.disk.loads.since = None;
                self.disk.loads.held = false;
                self.tabs.known = Some(self.editor.tabs().iter().map(|d| d.id).collect());
                self.tabs.opening.clear();
                self.notify_shell_file_opened(ShellFileOpenSource::Tools);
                self.set_focus(Focus::Editor);
            }
        } else {
            self.flash(format!("{} ({display})", t!("git-commit-open-deleted")));
        }
    }

    /// 事件流滚动位置上限（逻辑像素）。
    pub(crate) fn agent_events_max_scroll(&self) -> f32 {
        self.panels.sidebar.agent_events.max_scroll.max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::agent::Card;
    use winc_agent::Item;

    fn turn_key(session: &str, turn: &str) -> TurnKey {
        TurnKey {
            session: session.to_owned(),
            turn: turn.to_owned(),
        }
    }

    fn make_card(
        turn: TurnKey,
        id: &str,
        kind: ItemKind,
        text: &str,
        files: Vec<PathBuf>,
        file_stats: Vec<Option<LineChanges>>,
        time: Option<(i32, i32)>,
    ) -> Card {
        let mut card = Card::new(
            turn,
            Item {
                id: id.to_owned(),
                kind,
                text: text.to_owned(),
                output: String::new(),
                status: "completed".to_owned(),
                files,
                file_stats,
                cwd: None,
                exit_code: None,
                duration_ms: None,
            },
            true,
        );
        card.message_time = time;
        card
    }

    #[test]
    fn groups_events_by_turn_in_chronological_order_and_deduplicates_files_per_turn() {
        let t1 = turn_key("s1", "t1");
        let t2 = turn_key("s1", "t2");
        let t3 = turn_key("s1", "t3");
        let root = Path::new("G:/repo");
        let cards = vec![
            make_card(
                t1.clone(),
                "u1",
                ItemKind::User,
                "first   request\nsecond line",
                vec![],
                vec![],
                Some((10, 5)),
            ),
            make_card(
                t1.clone(),
                "f1",
                ItemKind::FileChange,
                "",
                vec![PathBuf::from("src/a.rs")],
                vec![Some(LineChanges {
                    added: 3,
                    removed: 1,
                })],
                Some((10, 6)),
            ),
            make_card(
                t1.clone(),
                "f1b",
                ItemKind::FileChange,
                "",
                vec![PathBuf::from("src/b.rs")],
                vec![None],
                Some((10, 7)),
            ),
            make_card(
                t1.clone(),
                "f2",
                ItemKind::FileChange,
                "",
                vec![PathBuf::from("src/a.rs")],
                vec![Some(LineChanges {
                    added: 2,
                    removed: 0,
                })],
                Some((10, 8)),
            ),
            // Turn 2 has no edits; turn 3 should still report number == 3.
            make_card(
                t2,
                "u2",
                ItemKind::User,
                "question only",
                vec![],
                vec![],
                None,
            ),
            make_card(
                t3.clone(),
                "u3",
                ItemKind::User,
                "fix a and c",
                vec![],
                vec![],
                None,
            ),
            // Same file in another turn should still be kept separately.
            make_card(
                t3.clone(),
                "f3",
                ItemKind::FileChange,
                "",
                vec![PathBuf::from("src/a.rs"), PathBuf::from("src/c.rs")],
                vec![],
                None,
            ),
        ];

        let stream = build_agent_event_stream(cards.iter(), Some(&t3), Some(root));
        assert!(stream.has_session);
        assert_eq!(stream.total_events, 4);
        assert_eq!(stream.turns.len(), 2);

        let first = &stream.turns[0];
        assert_eq!(first.number, 1);
        assert_eq!(first.prompt, "first request second line");
        assert_eq!(first.edited_file_count, 2);
        assert!(!first.running);
        assert_eq!(first.events.len(), 2);
        // Old src/a.rs was removed when f2 arrived, so src/b.rs precedes the newer src/a.rs.
        assert_eq!(first.events[0].key.1, "f1b");
        assert_eq!(first.events[0].time, Some((10, 7)));
        assert_eq!(first.events[1].key.1, "f2");
        assert_eq!(first.events[1].time, Some((10, 8)));
        match &first.events[1].kind {
            AgentStreamEventKind::FileEdit { display, stats, .. } => {
                assert_eq!(display, "src/a.rs");
                assert_eq!(
                    *stats,
                    Some(LineChanges {
                        added: 2,
                        removed: 0,
                    })
                );
            }
        }

        let second = &stream.turns[1];
        assert_eq!(second.number, 3);
        assert_eq!(second.prompt, "fix a and c");
        assert_eq!(second.edited_file_count, 2);
        assert!(second.running);
        assert_eq!(second.events.len(), 2);
        match &second.events[1].kind {
            AgentStreamEventKind::FileEdit {
                display,
                name,
                dir,
                stats,
                ..
            } => {
                assert_eq!(display, "src/c.rs");
                assert_eq!(name, "c.rs");
                assert_eq!(dir, "src");
                assert_eq!(*stats, None);
            }
        }
    }

    #[test]
    fn normalizes_file_urls_and_windows_drive_slashes() {
        let root = Path::new("G:/code/Winc");
        let (path, display, name, dir) = split_display_path(
            Path::new("file:///G:/code/Winc/src/my%20file.rs"),
            Some(root),
            Some(root),
        );
        assert!(same_file_path(&path, Path::new("G:/code/Winc/src/my file.rs")));
        assert_eq!(display, "src/my file.rs");
        assert_eq!(name, "my file.rs");
        assert_eq!(dir, "src");

        let (path2, _, name2, _) =
            split_display_path(Path::new("/G:/code/Winc/README.md"), Some(root), Some(root));
        assert!(same_file_path(&path2, Path::new("G:/code/Winc/README.md")));
        assert_eq!(name2, "README.md");

        let (path3, display3, _, _) = split_display_path(
            Path::new(r"\\?\G:\code\Winc\.\src\..\src\my file.rs"),
            Some(root),
            Some(root),
        );
        assert!(same_file_path(&path3, &path));
        assert_eq!(display3, "src/my file.rs");

        // Lowercase drive root should still strip cleanly for display.
        let lower_root = Path::new("g:/code/Winc");
        let (path4, display4, _, _) = split_display_path(
            Path::new("FILE:///G:/code/Winc/src//my%20file.rs"),
            Some(lower_root),
            Some(lower_root),
        );
        assert!(same_file_path(&path4, &path));
        assert_eq!(display4, "src/my file.rs");
    }

    #[test]
    fn deduplicates_same_file_across_relative_cwd_and_path_variants() {
        let t1 = turn_key("s1", "t1");
        let root = Path::new("G:/repo");
        let mut c1 = make_card(
            t1.clone(),
            "f1",
            ItemKind::FileChange,
            "",
            vec![PathBuf::from(r"\\?\G:\repo\.\src\a.rs")],
            vec![Some(LineChanges {
                added: 1,
                removed: 0,
            })],
            Some((10, 1)),
        );
        c1.item.cwd = None;
        let mut c2 = make_card(
            t1.clone(),
            "f2",
            ItemKind::FileChange,
            "",
            vec![PathBuf::from("a.rs")],
            vec![Some(LineChanges {
                added: 4,
                removed: 2,
            })],
            Some((10, 2)),
        );
        // Relative cwd against root should resolve to G:/repo/src/a.rs.
        c2.item.cwd = Some(PathBuf::from("src"));

        let stream = build_agent_event_stream([&c1, &c2].into_iter(), Some(&t1), Some(root));
        assert_eq!(stream.total_events, 1);
        assert_eq!(stream.turns.len(), 1);
        assert_eq!(stream.turns[0].edited_file_count, 1);
        assert_eq!(stream.turns[0].events[0].key.1, "f2");
        assert_eq!(stream.turns[0].events[0].time, Some((10, 2)));
        match &stream.turns[0].events[0].kind {
            AgentStreamEventKind::FileEdit { display, stats, .. } => {
                assert_eq!(display, "src/a.rs");
                assert_eq!(
                    *stats,
                    Some(LineChanges {
                        added: 4,
                        removed: 2,
                    })
                );
            }
        }
    }

    #[test]
    fn single_clicking_event_row_opens_file_in_shell_editor() {
        use crate::shell::{FrameMeta, HostContext, ShellFileOpenSource, ShellHost};
        use std::cell::Cell;
        use std::rc::Rc;
        use winit::event::MouseButton;

        struct OpenShell {
            opened: Rc<Cell<Option<ShellFileOpenSource>>>,
        }
        impl ShellHost for OpenShell {
            fn frame_meta(&self, _viewport: (f32, f32)) -> FrameMeta {
                let opened = self.opened.get().is_some();
                FrameMeta {
                    tools_rect: (!opened).then(|| Rect::new(600.0, 8.0, 320.0, 600.0)),
                    editor_rect: opened.then(|| Rect::new(260.0, 8.0, 660.0, 600.0)),
                    tools_agent_content: !opened,
                    ..Default::default()
                }
            }
            fn on_file_opened(&mut self, _ctx: &mut HostContext<'_>, source: ShellFileOpenSource) {
                self.opened.set(Some(source));
            }
        }

        let dir =
            std::env::temp_dir().join(format!("winc-agent-event-dblclick-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let dir = dir.canonicalize().unwrap();
        let file = dir.join("src/demo.rs");
        std::fs::write(&file, "fn main() {}\n").unwrap();
        let git_ok = |args: &[&str]| {
            std::process::Command::new("git")
                .current_dir(&dir)
                .args(args)
                .status()
                .is_ok_and(|s| s.success())
        };
        if !git_ok(&["init"])
            || !git_ok(&["config", "user.email", "test@example.com"])
            || !git_ok(&["config", "user.name", "Test"])
            || !git_ok(&["add", "."])
            || !git_ok(&["commit", "-m", "init"])
        {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        std::fs::write(&file, "fn main() { println!(\"edited\"); }\n").unwrap();

        let opened = Rc::new(Cell::new(None));
        let mut app = crate::app::snapshot::blank_app(false);
        app.shell = Some(Box::new(OpenShell {
            opened: opened.clone(),
        }));
        let mut panel = crate::app::agent::Panel::new();
        panel.root = Some(dir.clone());
        let mut conv = crate::app::agent::Conversation::new(winc_agent::Session {
            id: "s1".into(),
            cwd: dir.clone(),
            title: "demo".into(),
            model: None,
            effort: None,
            updated_at: None,
        });
        let turn = turn_key("s1", "t1");
        conv.transcript.push(make_card(
            turn.clone(),
            "u1",
            ItemKind::User,
            "edit demo",
            vec![],
            vec![],
            None,
        ));
        conv.transcript.push(make_card(
            turn,
            "f1",
            ItemKind::FileChange,
            "",
            vec![PathBuf::from("src/demo.rs")],
            vec![Some(LineChanges {
                added: 1,
                removed: 0,
            })],
            Some((12, 34)),
        ));
        panel.selected = Some("s1".into());
        panel.conversations.insert("s1".into(), conv);
        app.agent = Some(Box::new(panel));

        app.refresh_shell_meta((1000.0, 700.0));
        app.apply_shell_layout();
        crate::app::snapshot::paint(&mut app);

        assert!(!app.panels.sidebar.agent_events.hits.is_empty());
        let row = app.panels.sidebar.agent_events.hits[0].0;
        let (x, y) = (row.x + 40.0, row.y + row.h * 0.5);
        app.on_mouse_move(x, y);
        assert_eq!(app.pointer.hover, crate::app::Hover::AgentEventRow(0));
        app.on_mouse_down(MouseButton::Left);
        app.on_mouse_up(MouseButton::Left);
        assert_eq!(opened.get(), Some(ShellFileOpenSource::Tools));
        assert_eq!(
            app.editor.active().and_then(|d| d.path.as_deref()),
            Some(file.as_path())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dirty_file_single_click_opens_diff_and_double_click_opens_source() {
        use crate::shell::{FrameMeta, HostContext, ShellFileOpenSource, ShellHost};
        use std::cell::Cell;
        use std::rc::Rc;
        use winit::event::MouseButton;

        struct OpenShell {
            opened: Rc<Cell<Option<ShellFileOpenSource>>>,
        }
        impl ShellHost for OpenShell {
            fn frame_meta(&self, _viewport: (f32, f32)) -> FrameMeta {
                let opened = self.opened.get().is_some();
                FrameMeta {
                    tools_rect: Some(Rect::new(600.0, 8.0, 320.0, 600.0)),
                    editor_rect: opened.then(|| Rect::new(260.0, 8.0, 332.0, 600.0)),
                    tools_agent_content: true,
                    ..Default::default()
                }
            }
            fn on_file_opened(&mut self, _ctx: &mut HostContext<'_>, source: ShellFileOpenSource) {
                self.opened.set(Some(source));
            }
        }

        let dir =
            std::env::temp_dir().join(format!("winc-agent-event-gitdiff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let dir = dir.canonicalize().unwrap();
        let file = dir.join("src/demo.rs");
        std::fs::write(&file, "fn main() {}\n").unwrap();
        let git_ok = |args: &[&str]| {
            std::process::Command::new("git")
                .current_dir(&dir)
                .args(args)
                .status()
                .is_ok_and(|s| s.success())
        };
        if !git_ok(&["init"])
            || !git_ok(&["config", "user.email", "test@example.com"])
            || !git_ok(&["config", "user.name", "Test"])
            || !git_ok(&["add", "."])
            || !git_ok(&["commit", "-m", "init"])
        {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        std::fs::write(&file, "fn main() { println!(\"edited\"); }\n").unwrap();

        let opened = Rc::new(Cell::new(None));
        let mut app = crate::app::snapshot::blank_app(false);
        app.shell = Some(Box::new(OpenShell {
            opened: opened.clone(),
        }));
        app.git.root = Some(dir.clone());
        app.git.status = Some(winc_editor::git::Status {
            entries: vec![winc_editor::git::Entry {
                path: file.clone(),
                from: None,
                staged: None,
                unstaged: Some(winc_editor::git::Change::Modified),
                is_dir: false,
                is_submodule: false,
            }],
            ..Default::default()
        });
        let mut panel = crate::app::agent::Panel::new();
        panel.root = Some(dir.clone());
        let mut conv = crate::app::agent::Conversation::new(winc_agent::Session {
            id: "s1".into(),
            cwd: dir.clone(),
            title: "demo".into(),
            model: None,
            effort: None,
            updated_at: None,
        });
        let turn = turn_key("s1", "t1");
        conv.transcript.push(make_card(
            turn,
            "f1",
            ItemKind::FileChange,
            "",
            vec![PathBuf::from("src/demo.rs")],
            vec![Some(LineChanges {
                added: 1,
                removed: 0,
            })],
            Some((12, 34)),
        ));
        panel.selected = Some("s1".into());
        panel.conversations.insert("s1".into(), conv);
        app.agent = Some(Box::new(panel));

        app.refresh_shell_meta((1000.0, 700.0));
        app.apply_shell_layout();
        crate::app::snapshot::paint(&mut app);

        let row = app.panels.sidebar.agent_events.hits[0].0;
        app.on_mouse_move(row.x + 40.0, row.y + row.h * 0.5);
        app.on_mouse_down(MouseButton::Left);
        app.on_mouse_up(MouseButton::Left);
        assert_eq!(opened.get(), Some(ShellFileOpenSource::Tools));
        let active = app.editor.active();
        assert!(
            active.and_then(|d| d.diff.as_ref()).is_some(),
            "docs={} active_idx={:?} has_diff={:?} path={:?} title={:?} hit_path={:?}",
            app.editor.documents.len(),
            app.editor.active,
            active.map(|d| d.diff.is_some()),
            active.and_then(|d| d.path.as_deref()),
            active.and_then(|d| d.title.as_deref()),
            app.panels.sidebar.agent_events.hits[0].2,
        );
        assert!(app.agent_events_shown());
        app.on_mouse_down(MouseButton::Left);
        app.on_mouse_up(MouseButton::Left);
        let source = app.editor.active().unwrap();
        assert!(source.diff.is_none());
        assert_eq!(source.path.as_deref(), Some(file.as_path()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
