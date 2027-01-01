//! 插件页面上树形列表的操作，规则与文件树相同：按下即选中，松开时展开或收起有子项的行，方向键
//! 移动选中的行。选中和展开由 Winc 立即显示，再以 `winc/change` 和 `winc/click` 告知插件。

use winc_config::Json;
use winc_theme::TREE_ROW;

use super::super::pages::{ItemTree, Pick, TreeState};
use super::*;

/// 树形列表中的一项：所在页面、列表的标识和项的标识。
pub(crate) type PageItem = (DocumentId, Arc<str>, Arc<str>);

fn mouse_pick(modifiers: ModifiersState) -> Pick {
    if App::command_modifier(modifiers) {
        Pick::Toggle
    } else if modifiers.shift_key() {
        Pick::Range
    } else {
        Pick::Only
    }
}

impl App {
    /// 页面 `doc` 上标识为 `id` 的列表和它的状态。
    fn page_tree(&self, doc: DocumentId, id: &str) -> Option<(ItemTree, &TreeState)> {
        let page = self.plugin_page(doc)?;
        Some((page.item_tree(id)?.clone(), page.view.trees.get(id)?))
    }

    /// 命中树形列表的一行时，返回页面、列表和项的标识，供按下与松开时核对。
    pub(crate) fn page_tree_row(&self, hit: &PageHit) -> Option<PageItem> {
        let HitKind::TreeRow(at) = hit.kind else {
            return None;
        };
        let (item, _) = self.hits.page_items.get(at)?;
        Some((hit.doc, Arc::clone(&hit.id), Arc::clone(item)))
    }

    /// 命中范围 `hit` 所在的行没有完整显示时，返回完整的名称和说明。`at` 是本帧各行中的序号。
    pub(super) fn tree_row_tip(&self, hit: &PageHit, at: usize) -> Option<Arc<str>> {
        let (item, _) = self.hits.page_items.get(at).filter(|(_, cut)| *cut)?;
        let tree = self.plugin_page(hit.doc)?.item_tree(&hit.id)?;
        let item = &tree.items[tree.find(item)?];
        Some(match item.detail.is_empty() {
            true => Arc::from(&*item.text),
            false => Arc::from(format!("{}\n{}", item.text, item.detail)),
        })
    }

    /// 在列表的一行 `row` 上按下左键：立即选中，键盘焦点移到列表。松开时才算点击。
    ///
    /// 多选时，按住主修饰键单击增减选区，按住 Shift 单击从起点延伸到当前行。两者都不切换展开状态。
    pub(in crate::app) fn press_tree_row(&mut self, row: &PageItem) {
        let (doc, id, item) = row;
        let Some((tree, at, _)) = self
            .plugin_page(*doc)
            .and_then(|p| p.visible_tree_item(id, item))
        else {
            return;
        };
        if self.page_visible(*doc) {
            self.pick_tree_row(
                *doc,
                id,
                tree.clone(),
                at,
                mouse_pick(self.pointer.modifiers),
            );
        }
    }

    /// 选中列表的一行，键盘焦点移到列表。
    pub(super) fn pick_tree_row(
        &mut self,
        doc: DocumentId,
        id: &str,
        tree: ItemTree,
        at: usize,
        pick: Pick,
    ) {
        self.page_interaction(Some(doc));
        self.leave_page_field(doc);
        if self.preview_page() == Some(doc) {
            self.focus_preview(true);
        }
        self.set_focus(self.page_home_focus(doc));
        if let Some(page) = self.plugin_page_mut(doc) {
            page.view.selection = None;
        }
        self.select_tree_item(doc, id, &tree, at, pick);
        self.report_page_focus();
    }

    /// 点击和键盘激活都通知插件。鼠标增减选区时不改变展开状态。
    pub(super) fn click_tree_item(
        &mut self,
        doc: DocumentId,
        id: &str,
        item: &str,
        mouse: Option<ModifiersState>,
    ) {
        let Some((tree, at, state)) = self
            .plugin_page(doc)
            .and_then(|p| p.visible_tree_item(id, item))
        else {
            return;
        };
        let tree = tree.clone();
        let item = &tree.items[at];
        let adjusted = tree.multiple && mouse.is_some_and(|m| mouse_pick(m) != Pick::Only);
        if !adjusted && !state.picked(at) {
            self.select_tree_item(doc, id, &tree, at, Pick::Only);
        }
        if !adjusted && item.expandable {
            self.toggle_tree_item(doc, id, &tree, at);
        }
        let event = PageEvent::ClickItem {
            id: id.to_owned(),
            item: item.id.to_string(),
            modifiers: mouse.unwrap_or(self.pointer.modifiers),
        };
        self.send_page_event(doc, event);
    }

    /// 以方式 `pick` 选中 `tree` 中的第 `at` 项，键盘焦点移到列表。选中项改变时告知插件。
    fn select_tree_item(
        &mut self,
        doc: DocumentId,
        id: &str,
        tree: &ItemTree,
        at: usize,
        pick: Pick,
    ) {
        self.change_tree_selection(doc, id, |state| state.select(tree, at, pick));
    }

    /// 选中页面 `doc` 中键盘焦点所在的列表显示出来的全部项，返回焦点是否在可以选中多项的列表上。
    pub(super) fn select_all_tree_items(&mut self, doc: DocumentId) -> bool {
        let focus = self.plugin_page(doc).and_then(|page| page.focus.clone());
        let Some(id) = focus else {
            return false;
        };
        let Some((tree, _)) = self.page_tree(doc, &id).filter(|(tree, _)| tree.multiple) else {
            return false;
        };
        self.change_tree_selection(doc, &id, |state| state.select_all(&tree));
        true
    }

    /// 以 `change` 改变列表的选中项，键盘焦点移到列表。`change` 返回真时告知插件。
    fn change_tree_selection(
        &mut self,
        doc: DocumentId,
        id: &str,
        change: impl FnOnce(&mut TreeState) -> bool,
    ) {
        let Some(page) = self.plugin_page_mut(doc) else {
            return;
        };
        page.focus = Some(id.to_owned());
        let plugin = (!page.detached()).then(|| page.plugin.clone());
        if page.view.trees.get_mut(id).is_some_and(change) {
            self.queue_page_selection(doc, Arc::from(id), None);
            if let Some(plugin) = plugin {
                self.code_interacted(&plugin);
            }
        }
        self.request_redraw();
    }

    /// 标签组直接给出索引，树形列表在发出时才读取选区。
    pub(super) fn queue_page_selection(
        &mut self,
        doc: DocumentId,
        id: Arc<str>,
        value: Option<Json>,
    ) {
        let Some(plugins) = self.plugins.as_mut() else {
            return;
        };
        let persistent = plugins
            .pages
            .get(doc)
            .is_some_and(|page| page.editing.persists(&id, false));
        plugins.pages.queue_change(doc, id, "selected", value);
        if persistent {
            if let Some(page) = plugins.pages.get_mut(doc) {
                page.local_revision += 1;
            }
            self.page_modified(doc);
        }
    }

    /// 切换 `tree` 中第 `at` 项的展开状态并告知插件。
    fn toggle_tree_item(&mut self, doc: DocumentId, id: &str, tree: &ItemTree, at: usize) {
        let item = &tree.items[at];
        let Some(page) = self.plugin_page_mut(doc) else {
            return;
        };
        let Some(state) = page.view.trees.get_mut(id) else {
            return;
        };
        let open = state.toggle(item);
        page.view.revision += 1;
        if !open && state.gather(tree) {
            self.queue_page_selection(doc, Arc::from(id), None);
        }
        let (id, item) = (id.to_owned(), item.id.to_string());
        self.send_page_event(doc, PageEvent::Expand { id, item, open });
        self.request_redraw();
    }

    /// 展开页面 `doc` 的列表 `id` 中选中项的各级上级，使它显示出来。
    pub(in crate::app::plugins) fn open_to_tree_selection(&mut self, doc: DocumentId, id: &str) {
        let Some((tree, state)) = self.page_tree(doc, id) else {
            return;
        };
        let Some(at) = state.cursor_in(&tree) else {
            return;
        };
        let closed: Vec<_> = tree
            .ancestors(at)
            .skip(1)
            .filter(|&i| !state.is_open(&tree.items[i as usize]))
            .collect();
        for i in closed {
            self.toggle_tree_item(doc, id, &tree, i as usize);
        }
    }

    /// 键盘焦点是否在页面的树形列表上。
    pub(in crate::app) fn page_tree_focused(&self) -> bool {
        self.keyboard_page()
            .and_then(|doc| self.plugin_page(doc))
            .is_some_and(|page| {
                let key = page.focus.as_deref();
                key.is_some_and(|key| page.item_tree(key).is_some())
            })
    }

    /// 键盘焦点在页面 `doc` 的树形列表上时处理按键 `key`，返回是否已处理。
    ///
    /// `↑` `↓` 移动选中的行，`Home` `End` 选中第一行、最后一行，`PageUp` `PageDown` 翻一屏。
    /// 可以选中多项时，按住 `⇧` 扩展选区，`Esc` 把选区收回为当前行。`→` 展开或进入第一个子项，
    /// `←` 收起或回到上级。回车和空格等于点击。列表为空时不处理。
    pub(super) fn tree_key(&mut self, doc: DocumentId, key: &Key, space: bool) -> bool {
        let Some(id) = self.plugin_page(doc).and_then(|page| page.focus.clone()) else {
            return false;
        };
        let Some((tree, state)) = self.page_tree(doc, &id) else {
            return false;
        };
        let rows = state.shown(&tree);
        let Some(last) = rows.len().checked_sub(1) else {
            return false;
        };
        let current = state.row(&tree, &rows);
        let row = current.unwrap_or(0);
        let at = rows[row] as usize;
        let item = &tree.items[at];
        let open = state.is_open(item);
        // 翻一屏移动的行数为可见整行数减一，翻页后原来的最后一行仍然可见。
        let page = ((state.view_h / TREE_ROW).floor() as usize)
            .saturating_sub(1)
            .max(1);

        let next = match key {
            Key::Named(NamedKey::ArrowUp | NamedKey::ArrowDown) if current.is_none() => 0,
            Key::Named(NamedKey::ArrowUp) => row.saturating_sub(1),
            Key::Named(NamedKey::ArrowDown) => (row + 1).min(last),
            Key::Named(NamedKey::PageUp) => row.saturating_sub(page),
            Key::Named(NamedKey::PageDown) => (row + page).min(last),
            Key::Named(NamedKey::Home) => 0,
            Key::Named(NamedKey::End) => last,
            Key::Named(NamedKey::ArrowRight) if open => (row + 1).min(last),
            Key::Named(NamedKey::ArrowLeft) if !open => {
                let parent = item.parent.and_then(|at| rows.binary_search(&at).ok());
                parent.unwrap_or(row)
            }
            Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowRight) => {
                if item.expandable {
                    let page = self.plugin_page(doc).filter(|page| !page.detached());
                    if let Some(plugin) = page.map(|page| page.plugin.clone()) {
                        self.code_interacted(&plugin);
                    }
                    self.toggle_tree_item(doc, &id, &tree, at);
                    self.reveal_page_focus(doc, &id);
                }
                return true;
            }
            _ if space || *key == Key::Named(NamedKey::Enter) => {
                if current.is_some() {
                    self.click_tree_item(doc, &id, &item.id, None);
                    self.reveal_page_focus(doc, &id);
                }
                return true;
            }
            Key::Named(NamedKey::Escape) if state.several() => row,
            _ => return false,
        };
        let extend = !matches!(
            key,
            Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowRight | NamedKey::Escape)
        );
        let pick = match self.pointer.modifiers.shift_key() && extend {
            true => Pick::Range,
            false => Pick::Only,
        };
        if current != Some(next) || state.several() || !state.picked(at) {
            self.select_tree_item(doc, &id, &tree, rows[next] as usize, pick);
        }
        self.reveal_page_focus(doc, &id);
        true
    }
}
