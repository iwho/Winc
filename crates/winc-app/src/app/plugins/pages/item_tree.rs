//! `tree` 节点：插件给出的树形列表，以及它在一个标签中的展开和选中状态。
//!
//! 各项按显示顺序平铺在一个数组中，每项记录其下各级子项的结尾，收起时整段跳过。

use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use winc_config::Json;

use super::super::code::FileMark;
use super::super::code::menus::{self, PageMenu};
use super::{ButtonImage, NodeKind, PageState, PluginPage, Span, SpanStyle};

/// 一个页面中各树形列表合计最多的项数。
pub(crate) const MAX_TREE_ITEMS: usize = 10_000;
/// 树形列表的各项最多嵌套的层数。
pub(crate) const MAX_TREE_DEPTH: usize = 32;
/// 插件在这段时间内给出刚告知它的选中项时，视为对通知的回应，不移回选中。
const ECHO: Duration = Duration::from_secs(1);

/// 名称之前的图标。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum ItemIcon {
    /// 文件名对应的类型图标。
    File(Box<str>),
    /// 文件树的目录图标，随展开状态开合。
    Folder,
    /// 内置图标或插件的 SVG，值为在 [`ItemTree::icons`] 中的序号。
    Image(u16),
}

/// 树形列表中的一项。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct TreeItem {
    /// 在所属列表中唯一的标识，随事件发回插件。
    pub id: Arc<str>,
    /// 名称。
    pub text: Box<str>,
    /// 名称的各段样式，最后一段在名称的结尾结束。名称没有分段时为空。
    pub spans: Box<[Span]>,
    /// 名称之后的淡色说明，没有时为空串。
    pub detail: Box<str>,
    /// 名称之前的图标。
    pub icon: Option<ItemIcon>,
    /// 右端的状态标记，名称随之着色。
    pub mark: Option<FileMark>,
    /// 右端的计数。
    pub count: Option<u64>,
    /// 右键菜单在 [`ItemTree::menus`] 中的序号。
    pub menu: Option<u8>,
    /// 悬停时的提示。
    pub tip: Option<Arc<str>>,
    /// 所在的层，从 0 起。
    pub depth: u8,
    /// 上级项的序号。
    pub parent: Option<u32>,
    /// 其下各级子项之后的序号，没有子项时为自身的下一项。
    pub end: u32,
    /// 是否可以展开：有子项，或插件说明子项尚未给出。
    pub expandable: bool,
    /// 插件给出的展开状态，没有给出时为 `None`。显示的状态见 [`TreeState`]。
    pub expanded: Option<bool>,
}

impl TreeItem {
    /// 依次返回名称的各段文字和样式，名称没有分段时为空。
    pub(crate) fn runs(&self) -> impl Iterator<Item = (&str, &SpanStyle)> {
        let mut start = 0;
        self.spans.iter().map(move |span| {
            let text = &self.text[start..span.end];
            start = span.end;
            (text, &span.style)
        })
    }
}

/// 插件给出的树形列表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ItemTree {
    /// 各项，按全部展开时的显示顺序排列。
    pub items: Arc<[TreeItem]>,
    /// 解析时建立的标识索引，随列表共享。
    pub(in crate::app::plugins) positions: Arc<HashMap<Arc<str>, u32>>,
    /// 各项用到的图标，不重复。
    pub icons: Arc<[ButtonImage]>,
    /// 各项用到的右键菜单。
    pub menus: Arc<[PageMenu]>,
    /// 插件给出的选中项的标识，为空时不选中任何项。没有给出时为 `None`。
    pub selected: Option<Arc<[Arc<str>]>>,
    /// 是否可以选中多项，由插件以数组给出选中项时为真。
    pub multiple: bool,
    /// 放不下的行是否横向滚动。为假时缩进有上限，放不下的文字截短或淡出。
    pub scroll_x: bool,
}

impl Hash for ItemTree {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // 索引由各项的标识和顺序唯一确定。
        self.items.hash(state);
        self.icons.hash(state);
        self.menus.hash(state);
        self.selected.hash(state);
        self.multiple.hash(state);
        self.scroll_x.hash(state);
    }
}

impl ItemTree {
    /// 返回标识为 `id` 的项的序号。
    pub(crate) fn find(&self, id: &str) -> Option<usize> {
        self.positions.get(id).map(|&at| at as usize)
    }

    /// 同一列表直接沿用序号，仅在内容替换后按标识定位。
    fn locate(&self, at: u32, target: &ItemTree) -> Option<u32> {
        if Arc::ptr_eq(&self.items, &target.items) {
            Some(at)
        } else {
            target.positions.get(&self.items[at as usize].id).copied()
        }
    }

    /// 从当前项开始，依次返回自身及各级上级。
    pub(in crate::app::plugins) fn ancestors(&self, at: u32) -> impl Iterator<Item = u32> + '_ {
        std::iter::successors(Some(at), |&at| self.items[at as usize].parent)
    }

    /// 行 `at` 的右键菜单。
    pub(in crate::app::plugins) fn menu(&self, at: usize) -> Option<&PageMenu> {
        let index = self.items[at].menu?;
        self.menus
            .get(usize::from(index))
            .filter(|menu| !menu.is_empty())
    }

    /// 各项的文字（含提示）的字符数，计入页面的文字总量。
    pub(super) fn chars(&self) -> usize {
        let count = |text: &str| text.chars().count();
        (self.items.iter())
            .map(|item| {
                count(&item.text) + count(&item.detail) + item.tip.as_deref().map_or(0, count)
            })
            .sum()
    }

    /// 各项和图标的字节数，计入页面的内存预算。
    pub(super) fn bytes(&self) -> usize {
        let shared = |text: &str| text.len() + 16;
        let items: usize = (self.items.iter())
            .map(|item| {
                let icon = match &item.icon {
                    Some(ItemIcon::File(name)) => name.len(),
                    _ => 0,
                };
                size_of::<TreeItem>()
                    + shared(&item.id)
                    + item.text.len()
                    + size_of_val(&*item.spans)
                    + item.detail.len()
                    + icon
                    + item.tip.as_deref().map_or(0, shared)
            })
            .sum();
        let selected = self
            .selected
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|id| shared(id) + size_of_val(id));
        let menus: usize = self.menus.iter().map(menus::page_bytes).sum();
        items
            + menus
            + self.positions.capacity() * size_of::<(Arc<str>, u32)>()
            + selected.sum::<usize>()
            + self.icons.iter().map(ButtonImage::bytes).sum::<usize>()
    }
}

/// 一项的展开状态。
#[derive(Debug, Clone, Copy)]
struct Fold {
    /// 插件上次给出的取值。
    given: Option<bool>,
    /// 是否展开。
    open: bool,
}

/// 选中一项的方式，与文件树相同。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pick {
    /// 只选中这一项。
    Only,
    /// 把这一项加入或移出选区。
    Toggle,
    /// 选中从扩展选区的起点到这一项之间显示出来的各项。
    Range,
}

/// 树形列表在一个标签中的状态。
///
/// 插件给出的取值与上次不同时才采用，重复给出或不给出时保留用户的选择。
#[derive(Debug, Clone, Default)]
pub(crate) struct TreeState {
    /// 上次同步的列表。各项和索引均与页面共享，重排后可按原标识恢复位置。
    tree: Option<ItemTree>,
    /// 插件指定的选中项尚未全部出现，用户自行选择后不再等待。
    pending: bool,
    /// 键盘当前行。增减选区时，刚移出选区的行仍可作为键盘移动的起点。
    cursor: Option<u32>,
    /// 扩展选区的起点。
    anchor: Option<u32>,
    /// 选中项在平铺数组中的序号，按显示顺序排列，不从当前行推断。
    chosen: Vec<u32>,
    /// 最近发出的选区摘要，防止插件的延迟响应覆盖新选择。
    told: VecDeque<(u64, Instant)>,
    /// 可以展开的项和插件给出过取值的项的展开状态。
    folds: HashMap<Arc<str>, Fold>,
    /// 布局和键盘导航共用可见行，内容或折叠状态变化时失效。
    rows: OnceLock<Arc<[u32]>>,
    /// 展开状态的版本号，布局据此判断是否重排。
    pub revision: u64,
    /// 上次绘制时列表所在滚动区域的高度（逻辑像素）。
    pub view_h: f32,
    /// 横向滚动时最宽一行的内容宽度，和测量时的界面字号（逻辑像素）。只计入绘制过的行，各行或
    /// 展开状态变化后重新计算。
    pub widest: (f32, f32),
}

impl TreeState {
    /// 项 `item` 是否展开着。
    pub(crate) fn is_open(&self, item: &TreeItem) -> bool {
        item.expandable && Self::open_after(self.folds.get(&item.id), item.expanded)
    }

    // 发布内容时先核对队列，再同步折叠状态。两处都以插件新给出的值为准。
    fn open_after(before: Option<&Fold>, given: Option<bool>) -> bool {
        match before {
            Some(fold) if given.is_none() || given == fold.given => fold.open,
            _ => given == Some(true),
        }
    }

    /// 依次返回 `tree` 中显示出来的各项的序号，收起的项的子项不计入。
    pub(crate) fn shown(&self, tree: &ItemTree) -> Arc<[u32]> {
        let collect = || {
            let mut rows = Vec::new();
            let mut at = 0;
            while let Some(item) = tree.items.get(at) {
                rows.push(at as u32);
                at = if self.is_open(item) {
                    at + 1
                } else {
                    item.end as usize
                };
            }
            Arc::from(rows)
        };
        if self
            .tree
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(&old.items, &tree.items))
        {
            Arc::clone(self.rows.get_or_init(collect))
        } else {
            collect()
        }
    }

    /// 键盘当前项在给定列表中的序号。分帧排版时可能仍在使用旧列表。
    pub(crate) fn cursor_in(&self, tree: &ItemTree) -> Option<u32> {
        let at = self.cursor?;
        self.tree.as_ref()?.locate(at, tree)
    }

    /// 按显示顺序生成本帧最后一次选择的值。
    pub(super) fn value(&self) -> Option<Json> {
        let tree = self.tree.as_ref()?;
        let mut ids = self
            .chosen
            .iter()
            .map(|&at| Json::String(tree.items[at as usize].id.to_string()));
        Some(if tree.multiple {
            Json::Array(ids.collect())
        } else {
            ids.next().unwrap_or(Json::Null)
        })
    }

    /// 只记录交给插件的选区。帧内合并及等待附件时被替换的值不会收到回显。
    pub(in crate::app::plugins) fn sent(&mut self, value: &Json) {
        let ids = value
            .as_array()
            .unwrap_or_else(|| std::slice::from_ref(value));
        let digest = selection_hash(ids.iter().filter_map(Json::as_str));
        let now = Instant::now();
        while self
            .told
            .front()
            .is_some_and(|(_, at)| now.duration_since(*at) >= ECHO)
        {
            self.told.pop_front();
        }
        self.told.push_back((digest, now));
    }

    /// 行 `at` 是否在选区中。
    pub(crate) fn picked(&self, at: usize) -> bool {
        self.chosen.binary_search(&(at as u32)).is_ok()
    }

    /// 是否选中了不止一项。
    pub(crate) fn several(&self) -> bool {
        self.chosen.len() > 1
    }

    /// 只接收仍在列表中且各级上级都已展开的行。发布新内容时可见行缓存还属于旧列表。
    pub(super) fn visible_item(&self, tree: &ItemTree, item: &str) -> Option<usize> {
        let at = tree.find(item)?;
        tree.ancestors(at as u32)
            .skip(1)
            .all(|parent| self.is_open(&tree.items[parent as usize]))
            .then_some(at)
    }

    /// 单选项可以由收起的上级代为显示，多选只包含仍可见的项。
    pub(super) fn accepts_selection(&self, tree: &ItemTree, value: &Json) -> bool {
        match (tree.multiple, value) {
            (false, Json::Null) => true,
            (false, Json::String(id)) => tree.find(id).is_some(),
            (true, Json::Array(ids)) => ids.iter().all(|id| {
                id.as_str()
                    .and_then(|id| self.visible_item(tree, id))
                    .is_some()
            }),
            _ => false,
        }
    }

    /// 续排期间可能仍在画旧列表。单选时由收起的上级代为显示。
    pub(crate) fn marks(&self, shown: &ItemTree, at: u32) -> bool {
        let Some(tree) = &self.tree else { return false };
        let Some(at) = shown.locate(at, tree) else {
            return false;
        };
        if tree.multiple {
            return self.picked(at as usize);
        }
        let item = &tree.items[at as usize];
        self.cursor.is_some_and(|cursor| {
            at == cursor || at < cursor && cursor < item.end && !self.is_open(item)
        })
    }

    /// 列表中的第 0 项始终可见。按先序排列时，隐藏项之前的最后一行就是收起它的可见上级。
    fn row_at(rows: &[u32], at: u32) -> usize {
        rows.partition_point(|&row| row <= at) - 1
    }

    /// 当前项在可见行中的位置。
    pub(crate) fn row(&self, tree: &ItemTree, rows: &[u32]) -> Option<usize> {
        Some(Self::row_at(rows, self.cursor_in(tree)?))
    }

    /// 以方式 `pick` 选中第 `at` 项，返回选区是否改变。
    pub(crate) fn select(&mut self, tree: &ItemTree, at: usize, pick: Pick) -> bool {
        self.pending = false;
        let at = at as u32;
        let changed = match pick {
            Pick::Toggle if tree.multiple => {
                match self.chosen.binary_search(&at) {
                    Ok(i) => {
                        self.chosen.remove(i);
                    }
                    Err(i) => self.chosen.insert(i, at),
                }
                self.anchor = Some(at);
                true
            }
            Pick::Range if tree.multiple => {
                let rows = self.shown(tree);
                let Ok(to) = rows.binary_search(&at) else {
                    return false;
                };
                let from = self
                    .anchor
                    .or(self.cursor)
                    .and_then(|at| rows.binary_search(&at).ok())
                    .unwrap_or(to);
                self.anchor = Some(rows[from]);
                self.replace_selection(&rows[from.min(to)..=from.max(to)])
            }
            _ => {
                self.anchor = Some(at);
                self.replace_selection(&[at])
            }
        };
        self.cursor = (!self.chosen.is_empty()).then_some(at);
        if self.cursor.is_none() {
            self.anchor = None;
        }
        changed
    }

    /// 选中全部可见行，保留已有的键盘位置。
    pub(crate) fn select_all(&mut self, tree: &ItemTree) -> bool {
        self.pending = false;
        let rows = self.shown(tree);
        self.cursor = self.cursor.or_else(|| rows.first().copied());
        self.replace_selection(&rows)
    }

    fn replace_selection(&mut self, rows: &[u32]) -> bool {
        if self.chosen == rows {
            return false;
        }
        self.chosen.clear();
        self.chosen.extend_from_slice(rows);
        true
    }

    /// 收起时将隐藏的选区、当前行和起点移到可见的上级。鼠标操作和插件重绘共用此规则。
    pub(in crate::app::plugins) fn gather(&mut self, tree: &ItemTree) -> bool {
        if !tree.multiple || self.chosen.is_empty() || self.folds.is_empty() {
            return false;
        }
        let rows = self.shown(tree);
        let visible = |at| rows[Self::row_at(&rows, at)];
        self.cursor = self.cursor.map(visible);
        self.anchor = self.anchor.map(visible);
        let mut changed = false;
        for row in &mut self.chosen {
            let next = visible(*row);
            changed |= next != *row;
            *row = next;
        }
        if changed {
            self.chosen.dedup();
        }
        changed
    }

    /// 切换项 `item` 的展开状态，返回是否展开。
    pub(crate) fn toggle(&mut self, item: &TreeItem) -> bool {
        let open = !self.is_open(item);
        let given = item.expanded;
        self.folds
            .insert(Arc::clone(&item.id), Fold { given, open });
        self.rows.take();
        self.revision = super::tree::next_revision();
        self.widest = Default::default();
        open
    }

    /// 按标识核对新列表。只有内容变化迫使选区改变时才回报插件。
    fn sync(&mut self, tree: &ItemTree) -> bool {
        let previous = self.tree.as_ref();
        let same = previous.is_some_and(|old| Arc::ptr_eq(&old.items, &tree.items));
        let switched = previous.is_some_and(|old| old.multiple != tree.multiple);
        let changed = switched || previous.is_none_or(|old| old.selected != tree.selected);
        if same && !changed {
            return false;
        }
        let old = self.tree.replace(tree.clone());
        let previous = old.as_ref();
        if !same {
            self.rows.take();
            self.widest = Default::default();
            self.sync_folds(tree);
        }
        if switched {
            self.told.clear();
        }
        if changed {
            self.pending = tree.selected.as_ref().is_some_and(|ids| !self.echoes(ids));
        }

        let locate = |at: u32| previous?.locate(at, tree);
        let cursor = self.cursor.and_then(locate);
        self.anchor = self.anchor.and_then(locate);
        // 等待部分子项时，只有新项出现才重新应用选择。反复重绘不能重复上报同一次折叠。
        let appeared = |id: &Arc<str>| {
            previous.is_some_and(|old| !old.positions.contains_key(id))
                && tree.positions.contains_key(id)
        };
        if self.pending
            && let Some(ids) = &tree.selected
            && (changed || ids.iter().any(appeared))
        {
            let mut rows: Vec<u32> = ids
                .iter()
                .filter_map(|id| tree.positions.get(id).copied())
                .collect();
            self.pending = rows.len() != ids.len();
            if !rows.is_empty() || ids.is_empty() {
                rows.sort_unstable();
                rows.dedup();
                let kept = cursor.filter(|row| rows.binary_search(row).is_ok());
                if kept.is_none() {
                    self.anchor = None;
                }
                self.cursor = kept.or_else(|| rows.first().copied());
                self.chosen = rows;
                return self.gather(tree);
            }
        }

        // 最后一个选中项消失时，回退到它的上级。当前行可能已被移出选区。
        let old_len = self.chosen.len();
        let selected = self
            .cursor
            .filter(|at| self.chosen.binary_search(at).is_ok())
            .or_else(|| self.chosen.first().copied());
        self.chosen.retain_mut(|at| {
            let Some(next) = locate(*at) else {
                return false;
            };
            *at = next;
            true
        });
        self.chosen.sort_unstable();
        let lost = self.chosen.len() != old_len;
        if self.chosen.is_empty()
            && let (Some(old), Some(at)) = (previous, selected)
            && let Some(parent) = old.ancestors(at).skip(1).find_map(locate)
        {
            self.chosen.push(parent);
        }
        self.cursor = if !lost && tree.multiple {
            cursor
        } else {
            cursor.filter(|at| self.chosen.binary_search(at).is_ok())
        }
        .or_else(|| self.chosen.first().copied());
        if self.cursor.is_none() || !tree.multiple {
            self.anchor = None;
        }
        if !tree.multiple && self.chosen.len() > 1 {
            self.chosen.clear();
            self.chosen.extend(self.cursor);
        }
        self.gather(tree) || lost
    }

    /// 采用插件新给出的展开状态，不再记录已不在内容中的项。
    fn sync_folds(&mut self, tree: &ItemTree) {
        let old = std::mem::take(&mut self.folds);
        let mut changed = false;
        for item in tree.items.iter() {
            let given = item.expanded;
            if !item.expandable && given.is_none() {
                continue;
            }
            let before = old.get(&item.id);
            let open = Self::open_after(before, given);
            changed |= before.is_none_or(|fold| fold.open != open);
            self.folds
                .insert(Arc::clone(&item.id), Fold { given, open });
        }
        if changed {
            self.revision = super::tree::next_revision();
        }
    }

    /// 插件给出的选中项 `chosen` 是否只是对近期通知的回应。用户可能已经选中了别的项，此时不移回。
    fn echoes(&self, chosen: &[Arc<str>]) -> bool {
        if self.told.back().is_none_or(|(_, at)| at.elapsed() >= ECHO) {
            return false;
        }
        let digest = selection_hash(chosen.iter().map(AsRef::as_ref));
        self.told
            .iter()
            .rev()
            .any(|&(hash, at)| hash == digest && at.elapsed() < ECHO)
    }
}

fn selection_hash<'a>(ids: impl Iterator<Item = &'a str>) -> u64 {
    let mut hash = DefaultHasher::new();
    for id in ids {
        id.hash(&mut hash);
    }
    hash.finish()
}

impl PluginPage {
    /// 返回仍显示的树形列表、行号与状态。收起的子项不接收点击或菜单动作。
    pub(in crate::app::plugins) fn visible_tree_item(
        &self,
        id: &str,
        item: &str,
    ) -> Option<(&ItemTree, usize, &TreeState)> {
        let tree = self.item_tree(id)?;
        let state = self.view.trees.get(id)?;
        Some((tree, state.visible_item(tree, item)?, state))
    }

    /// 标识为 `id` 的显示出来的树形列表。
    pub(crate) fn item_tree(&self, id: &str) -> Option<&ItemTree> {
        let PageState::Ready(content) = &self.state else {
            return None;
        };
        match &content.visible(id, &self.view)?.kind {
            NodeKind::Tree(tree) => Some(tree),
            _ => None,
        }
    }

    /// 显示出来的节点 `id` 的右键菜单。`item` 为树形列表中的一项时返回这一项的菜单。
    pub(in crate::app::plugins) fn node_menu(
        &self,
        id: &str,
        item: Option<&str>,
    ) -> Option<&PageMenu> {
        match item {
            Some(item) => {
                let (tree, at, _) = self.visible_tree_item(id, item)?;
                tree.menu(at)
            }
            None => {
                let PageState::Ready(tree) = &self.state else {
                    return None;
                };
                match &tree.visible(id, &self.view)?.kind {
                    NodeKind::Box {
                        menu, open: true, ..
                    } if !menu.is_empty() => Some(menu),
                    _ => None,
                }
            }
        }
    }

    /// 内容变化之后核对各树形列表的状态，返回需要通知插件选区变化的列表标识。
    pub(crate) fn sync_trees(&mut self) -> Vec<Arc<str>> {
        let PageState::Ready(content) = &self.state else {
            return Vec::new();
        };
        let mut old = std::mem::take(&mut self.view.trees);
        let mut moved = Vec::new();
        for (id, tree) in content.item_trees() {
            let mut state = old.remove(id).unwrap_or_default();
            if state.sync(tree) {
                moved.push(Arc::clone(id));
            }
            self.view.trees.insert(Arc::clone(id), state);
        }
        moved
    }
}
