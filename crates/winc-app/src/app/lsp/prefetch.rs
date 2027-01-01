//! 远端工作区按住 `Ctrl`/`Cmd` 悬停在标识符上时，预取定义位置及未打开的目标文件。字符串中的
//! 名字在本机也预取，有定义时才显示为链接。
//!
//! 悬停稳定 [`PREFETCH_DELAY`] 后在后台发出 `textDocument/definition`；结果只有一处且目标
//! 文件尚未打开时，同时在后台读取目标文件。用户随后点击时直接复用已取得的结果和文件内容；
//! 鼠标移开或松开修饰键时取消预取，已点击的查询则按发起跳转时的文档和光标位置校验。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use winc_editor::{Document, DocumentId, Opened, ReadProgress};
use winc_lsp::{Location, PositionEncoding, Request, RequestError, Response};

use super::features::Feature;
use super::navigation::{Goal, dedup_locations};
use super::{App, ServerKey};
use crate::app::editor::definition::NavigationPoint;
use crate::app::editor::links::TextLink;

/// 按住修饰键悬停多久后开始预取定义，避免鼠标快速扫过代码时发出无用请求。
pub(super) const PREFETCH_DELAY: Duration = Duration::from_millis(100);

/// 一次预取对应的标识符位置与文档版本。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PrefetchKey {
    /// 源文档标识。
    pub(super) doc: DocumentId,
    /// 发起预取时的文档版本。
    pub(super) revision: u64,
    /// 标识符起点（字符偏移）。
    pub(super) from: usize,
    /// 标识符终点（字符偏移，不含）。
    pub(super) to: usize,
    /// 字符串里的表达式可能与宿主语言的分词不同，按指针所指的字符查询。
    quoted_at: Option<usize>,
}

impl PrefetchKey {
    /// 仅对普通代码标识符预取（排除网址与差异视图）。
    fn from_link(link: &TextLink) -> Option<Self> {
        (link.url.is_none() && link.diff_side.is_none()).then_some(Self {
            doc: link.doc,
            revision: link.revision,
            from: link.from,
            to: link.to,
            quoted_at: link.quoted_at,
        })
    }

    fn matches(&self, doc: DocumentId, revision: u64, pos: usize) -> bool {
        self.doc == doc
            && self.revision == revision
            && ((self.from..self.to).contains(&pos) || self.quoted_at.is_none() && pos == self.to)
    }

    /// 字符串按服务器返回的来源范围复用，同一名字内移动指针不重复请求。
    fn covers(&self, other: &Self) -> bool {
        match (self.quoted_at, other.quoted_at) {
            (Some(_), Some(pos)) => self.matches(other.doc, other.revision, pos),
            _ => self == other,
        }
    }
}

/// 预取文件读取槽位，与启动预读 `LaunchSlot` 采用相同的双向交接机制。
#[derive(Default)]
enum PrefetchSlot {
    #[default]
    Waiting,
    Ready(Box<Opened>),
    Attached(Box<dyn FnOnce(Opened) + Send>),
}

impl PrefetchSlot {
    fn put(slot: &Mutex<Self>, value: Self) {
        let previous = {
            let mut state = slot.lock().unwrap_or_else(PoisonError::into_inner);
            if matches!(*state, Self::Waiting) {
                *state = value;
                return;
            }
            std::mem::take(&mut *state)
        };
        match (previous, value) {
            (Self::Ready(opened), Self::Attached(send))
            | (Self::Attached(send), Self::Ready(opened)) => send(*opened),
            _ => {}
        }
    }
}

/// 后台预取中的未打开远端目标文件；丢弃时若尚未交接给正式读取任务，自动取消在途传输。
pub(in crate::app) struct PrefetchedFile {
    path: PathBuf,
    progress: Option<ReadProgress>,
    slot: Arc<Mutex<PrefetchSlot>>,
}

impl PrefetchedFile {
    fn start(path: PathBuf) -> Self {
        let progress = ReadProgress::default();
        let slot: Arc<Mutex<PrefetchSlot>> = Arc::default();
        let worker_path = path.clone();
        let worker_progress = progress.clone();
        let worker_slot = Arc::clone(&slot);
        winc_editor::background::spawn_blocking(move || {
            let opened = Document::read_with_progress(&worker_path, &worker_progress);
            if worker_progress.is_cancelled() {
                return;
            }
            PrefetchSlot::put(&worker_slot, PrefetchSlot::Ready(Box::new(opened)));
        });
        Self {
            path,
            progress: Some(progress),
            slot,
        }
    }

    #[cfg(test)]
    fn from_ready(path: PathBuf, opened: Opened) -> Self {
        let slot = Arc::new(Mutex::new(PrefetchSlot::Ready(Box::new(opened))));
        Self {
            path,
            progress: Some(ReadProgress::default()),
            slot,
        }
    }

    /// 预取的文件路径是否与 `path` 相同。
    pub(in crate::app) fn matches(&self, path: &Path) -> bool {
        self.path == path
    }

    /// 文件已读完时立即取出 `Opened`；仍在传输时返回 `None`，由调用方改用 [`Self::attach`]。
    pub(in crate::app) fn take_ready(&mut self) -> Option<Opened> {
        let mut state = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        match std::mem::take(&mut *state) {
            PrefetchSlot::Ready(opened) => {
                // 已完成并交接，丢弃时无需再取消。
                self.progress = None;
                Some(*opened)
            }
            other => {
                *state = other;
                None
            }
        }
    }

    /// 移交在途读取的进度句柄并挂接完成回调，丢弃本包装器后不再取消传输。
    pub(in crate::app) fn attach(
        mut self,
        on_ready: impl FnOnce(Opened) + Send + 'static,
    ) -> ReadProgress {
        let progress = self.progress.take().unwrap_or_default();
        PrefetchSlot::put(&self.slot, PrefetchSlot::Attached(Box::new(on_ready)));
        progress
    }
}

impl Drop for PrefetchedFile {
    fn drop(&mut self) {
        if let Some(progress) = self.progress.take() {
            progress.cancel();
        }
    }
}

/// 悬停定义预取的状态机。
#[derive(Default)]
pub(super) struct Prefetch {
    /// 鼠标下的名字，不变时不重复预取。
    target: Option<PrefetchKey>,
    /// 正在等待 [`PREFETCH_DELAY`] 到期的悬停位置。
    due: Option<Instant>,
    /// 当前已发出或已完成的一次预取。
    state: PrefetchState,
}

#[derive(Default)]
enum PrefetchState {
    #[default]
    Idle,
    /// 定义请求在途；`promote` 不为空表示用户已经点击，应答回来后直接完成跳转。
    Querying {
        key: PrefetchKey,
        promote: Option<(Goal, String, NavigationPoint)>,
    },
    /// 定义结果已就绪，可能同时附带目标文件的预取读取。
    Ready {
        key: PrefetchKey,
        server: Box<ServerKey>,
        wake: u64,
        encoding: PositionEncoding,
        locations: Vec<Location>,
        file: Option<PrefetchedFile>,
    },
}

impl Prefetch {
    /// 已应答时采用服务器确认的范围，等待计时器时采用指针所在的范围。
    fn key(&self) -> Option<PrefetchKey> {
        match &self.state {
            PrefetchState::Idle => self.target,
            PrefetchState::Querying { key, .. } | PrefetchState::Ready { key, .. } => Some(*key),
        }
    }

    /// 清除预取并取消尚未交给导航的目标文件读取。
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn accepts_reply(&self, key: PrefetchKey) -> bool {
        matches!(&self.state, PrefetchState::Querying { key: active, .. } if *active == key)
    }
}

impl App {
    fn can_prefetch_definition(&self, key: PrefetchKey) -> bool {
        self.editor.document(key.doc).is_some_and(|doc| {
            doc.revision == key.revision
                && doc.lsp_attached()
                && (key.quoted_at.is_some()
                    || doc.path.as_deref().is_some_and(winc_backend::is_remote))
        })
    }

    /// 返回可以显示的链接：字符串中的名字要求预取已找到定义，范围采用服务器给出的来源范围。
    pub(in crate::app) fn confirmed_link(&self, link: TextLink) -> Option<TextLink> {
        if link.quoted_at.is_none() {
            return Some(link);
        }
        let wanted = PrefetchKey::from_link(&link)?;
        match &self.lsp.prefetch.state {
            PrefetchState::Ready { key, locations, .. }
                if !locations.is_empty() && key.covers(&wanted) =>
            {
                Some(TextLink {
                    from: key.from,
                    to: key.to,
                    quoted_at: key.quoted_at,
                    ..link
                })
            }
            _ => None,
        }
    }

    /// 鼠标下的名字变化时更新定义预取：只用于已接入语言服务器的文档，本机文档只预取字符串中的
    /// 名字。
    pub(in crate::app) fn update_definition_prefetch(&mut self, link: Option<&TextLink>) {
        // 点击已将请求转为导航，鼠标移开或松开修饰键不再取消它。
        if let PrefetchState::Querying {
            promote: Some((_, _, origin)),
            ..
        } = &self.lsp.prefetch.state
            && self.navigation_here() == Some(*origin)
        {
            return;
        }
        let next = link
            .and_then(PrefetchKey::from_link)
            .filter(|&key| self.can_prefetch_definition(key));
        let prefetch = &mut self.lsp.prefetch;
        let current = prefetch.key();
        prefetch.target = next;
        if let (Some(active), Some(key)) = (current, next)
            && active.covers(&key)
        {
            return;
        }
        prefetch.state = PrefetchState::Idle;
        prefetch.due = next.map(|_| Instant::now() + PREFETCH_DELAY);
    }

    /// 推进悬停预取计时器：到期后发出 `textDocument/definition` 请求。
    pub(super) fn lsp_prefetch_tick(&mut self, now: Instant) -> Option<Instant> {
        let key = self.lsp.prefetch.key()?;
        if !self.can_prefetch_definition(key) {
            self.lsp.prefetch.clear();
            return None;
        }
        let due = self.lsp.prefetch.due?;
        if now < due {
            return Some(due);
        }
        self.lsp.prefetch.due = None;
        self.lsp.prefetch.state = PrefetchState::Querying { key, promote: None };
        let sent = self.request_lsp_in(
            key.doc,
            Feature::PrefetchDefinition(key),
            move |doc, caps| {
                let at = key.quoted_at.unwrap_or(key.from);
                let position = caps.encoding.position(doc.text().rope()?, at)?;
                caps.definition.then_some(Request::Definition(position))
            },
        );
        if !sent {
            self.lsp.prefetch.state = PrefetchState::Idle;
        }
        None
    }

    /// 处理预取的 `textDocument/definition` 应答。
    pub(super) fn lsp_prefetch_definition_result(
        &mut self,
        server: ServerKey,
        wake: u64,
        encoding: PositionEncoding,
        key: PrefetchKey,
        result: Result<Response, RequestError>,
    ) {
        let PrefetchState::Querying {
            key: active,
            promote,
        } = std::mem::take(&mut self.lsp.prefetch.state)
        else {
            return;
        };
        if active != key {
            return;
        }
        if let Some((goal, name, origin)) = promote {
            if self.navigation_here() == Some(origin) {
                self.lsp_navigation_result(server, goal, name, wake, encoding, result);
            }
            return;
        }
        let Ok(Response::Definition(mut locations)) = result else {
            return;
        };
        // 文档已关闭或已修改时丢弃过期结果。
        let Some(doc) = (self.editor.document(key.doc)).filter(|doc| doc.revision == key.revision)
        else {
            return;
        };
        let origin = key.quoted_at.and_then(|at| {
            let range = encoding.char_range(doc.text().rope()?, locations.first()?.origin?)?;
            range.contains(&at).then_some(range)
        });
        let key = origin.map_or(key, |range| PrefetchKey {
            from: range.start,
            to: range.end,
            ..key
        });
        dedup_locations(&mut locations);
        let file = (locations.len() == 1)
            .then(|| self.prefetch_target_file(&server, &locations[0]))
            .flatten();
        self.lsp.prefetch.state = PrefetchState::Ready {
            key,
            server: Box::new(server),
            wake,
            encoding,
            locations,
            file,
        };
        if key.quoted_at.is_some() {
            self.update_text_link();
        }
    }

    /// 当唯一定义位于未打开的远端文件时，在后台预取文件内容。
    fn prefetch_target_file(
        &self,
        server: &ServerKey,
        location: &Location,
    ) -> Option<PrefetchedFile> {
        let source = super::LspSource(Arc::new(server.clone()));
        let path = self.lsp_source_path(Some(&source), &location.uri)?;
        if !winc_backend::is_remote(&path) {
            return None;
        }
        if self
            .editor
            .documents
            .iter()
            .any(|open| open.path.as_deref() == Some(path.as_path()))
        {
            return None;
        }
        Some(PrefetchedFile::start(path))
    }

    /// 点击转到定义时尝试复用已预取的结果或在途请求；命中时返回 `true`。
    pub(super) fn try_prefetched_definition(&mut self, beside: bool) -> bool {
        let Some(doc) = self.editor.active() else {
            return false;
        };
        let (doc_id, revision, caret) = (doc.id, doc.revision, doc.selection.head);
        let prefetch = &self.lsp.prefetch;
        let Some(key) = prefetch.key() else {
            return false;
        };
        if !key.matches(doc_id, revision, caret) {
            return false;
        }
        let Some(origin) = self.navigation_here() else {
            return false;
        };
        let name = if key.quoted_at.is_some() {
            doc.text_range(key.from, key.to)
        } else {
            self.name_span()
                .and_then(|(start, end)| doc.text_range(start, end))
        }
        .unwrap_or_default();
        let goal = if beside {
            Goal::DefinitionBeside
        } else {
            Goal::Definition
        };
        // 在悬停延时内点击时立即发出这一次查询，避免普通导航和预取各发一次。
        if let Some(due) = prefetch.due {
            self.lsp_prefetch_tick(due);
        }
        self.lsp.prefetch.target = None;
        match std::mem::take(&mut self.lsp.prefetch.state) {
            PrefetchState::Querying { key, .. } => {
                self.lsp.prefetch.state = PrefetchState::Querying {
                    key,
                    promote: Some((goal, name, origin)),
                };
                true
            }
            PrefetchState::Ready {
                server,
                wake,
                encoding,
                locations,
                file,
                ..
            } => {
                self.disk.loads.prefetched = file;
                self.lsp_navigation_result(
                    *server,
                    goal,
                    name,
                    wake,
                    encoding,
                    Ok(Response::Definition(locations)),
                );
                // 未被 `load_in_background` 消费的预取文件立即释放并取消在途传输。
                self.disk.loads.prefetched = None;
                true
            }
            PrefetchState::Idle => false,
        }
    }
}

#[cfg(test)]
mod tests;
