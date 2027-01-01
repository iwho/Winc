//! `tree` 节点的读取：校验各项，按上限截取，平铺成显示顺序。

use std::collections::HashMap;
use std::sync::Arc;

use winc_config::Json;

use super::super::marks::file_kind;
use super::super::menus;
use super::super::messages::{MAX_INTEGER, integer, plain};
use super::{MAX_TOOLTIP, Reader, flag, push_spans};
use crate::app::plugins::pages::{
    ButtonImage, ItemIcon, ItemTree, MAX_TREE_DEPTH, MAX_TREE_ITEMS, RichText, Span, TreeItem,
};

/// 项的标识最多的字符数。文件路径可以直接用作标识，因此比节点的标识长。
pub(in crate::app::plugins::code) const MAX_ITEM_ID: usize = 1024;
/// 项的名称、说明和图标的文件名各自最多保留的字符数。
pub(in crate::app::plugins::code) const MAX_ITEM_TEXT: usize = 2000;
/// 一个列表最多的右键菜单数。
pub(in crate::app::plugins::code) const MAX_MENUS: usize = 32;

/// 读取 `tree` 节点。没有 `items`，或 `selected`、`menus` 无效时为 `None`。
///
/// 没有名称、标识无效或重复的项连同子项略去，超出项数和层数上限的项同样略去，都计入
/// [`Reader::dropped`]。
pub(super) fn read(item: &Json, reader: &mut Reader<'_>) -> Option<ItemTree> {
    let list = item.get("items")?.as_array()?;
    let id = |value: &Json| Some(Arc::from(item_id(value)?));
    let multiple = item.get("selected").and_then(Json::as_array).is_some();
    let selected: Option<Arc<[Arc<str>]>> = match item.get("selected") {
        None => None,
        Some(Json::Null) => Some(Arc::from([])),
        Some(Json::Array(list)) if list.len() <= MAX_TREE_ITEMS => {
            Some(list.iter().map(id).collect::<Option<_>>()?)
        }
        Some(value) => Some(Arc::from([id(value)?])),
    };
    let mut names = HashMap::new();
    let mut menus = Vec::new();
    if let Some(given) = item.get("menus").filter(|menus| **menus != Json::Null) {
        let given = given.as_object().filter(|menus| menus.len() <= MAX_MENUS)?;
        for (name, menu) in given {
            names.insert(name.as_str(), menus.len() as u8);
            menus.push(menus::read(menu, |icon| reader.icons.symbol(icon))?.into());
        }
    }
    let mut items = Items {
        room: reader.metadata,
        reader,
        items: Vec::new(),
        ids: HashMap::new(),
        icons: Vec::new(),
        known: HashMap::new(),
        menus: names,
    };
    items.list(list, None);
    Some(ItemTree {
        items: items.items.into(),
        positions: Arc::new(items.ids),
        icons: items.icons.into(),
        menus: menus.into(),
        selected,
        multiple,
        scroll_x: flag(item, "scrollX"),
    })
}

fn item_id(value: &Json) -> Option<&str> {
    value
        .as_str()
        .filter(|id| !id.is_empty() && id.chars().nth(MAX_ITEM_ID).is_none())
}

/// 读取各项时的进度。
struct Items<'r, 'i, 'j> {
    reader: &'r mut Reader<'i>,
    /// 图标还可以占用的字节数。
    room: usize,
    /// 已保留的项。
    items: Vec<TreeItem>,
    /// 各标识在平铺数组中的位置，同时用于去重。
    ids: HashMap<Arc<str>, u32>,
    /// 已用到的图标，不重复。
    icons: Vec<ButtonImage>,
    /// 各图标名称在 `icons` 中的序号，无法读取的为 `None`。
    known: HashMap<&'j str, Option<u16>>,
    /// 各菜单的名称和序号。
    menus: HashMap<&'j str, u8>,
}

impl<'j> Items<'_, '_, 'j> {
    /// 读取第 `parent` 项（为 `None` 时是最上一级）的子项 `list`。
    fn list(&mut self, list: &'j [Json], parent: Option<u32>) {
        for (at, item) in list.iter().enumerate() {
            if self.items.len() >= self.reader.items {
                self.reader.dropped += list.len() - at;
                return;
            }
            if self.item(item, parent).is_none() {
                self.reader.dropped += 1;
            }
        }
    }

    /// 读取一项和它的子项。
    fn item(&mut self, item: &'j Json, parent: Option<u32>) -> Option<()> {
        let id = item_id(item.get("id")?)?;
        if self.ids.contains_key(id) {
            return None;
        }
        let (text, spans) = match item.get("spans") {
            Some(spans) => self.spans(spans.as_array()?),
            None => (self.text(item, "text", MAX_ITEM_TEXT)?, Box::default()),
        };
        let detail = self.text(item, "detail", MAX_ITEM_TEXT);
        let tip = self.text(item, "tooltip", MAX_TOOLTIP);
        let icon = self.icon(item);
        let id: Arc<str> = Arc::from(id);
        let at = self.items.len();
        self.ids.insert(Arc::clone(&id), at as u32);
        let depth = parent.map_or(0, |parent| self.items[parent as usize].depth + 1);
        self.items.push(TreeItem {
            id,
            text: text.into(),
            spans,
            detail: detail.unwrap_or_default().into(),
            icon,
            mark: item.get("mark").and_then(Json::as_str).and_then(file_kind),
            count: integer(item.get("count"), 0.0, MAX_INTEGER),
            menu: (item.get("menu").and_then(Json::as_str))
                .and_then(|name| self.menus.get(name).copied()),
            tip: (tip.filter(|tip| !tip.trim().is_empty())).map(Arc::from),
            depth,
            parent,
            end: 0,
            expandable: flag(item, "expandable"),
            expanded: item.get("expanded").and_then(Json::as_bool),
        });

        let children = (item.get("items").and_then(Json::as_array)).unwrap_or(&[]);
        if usize::from(depth) + 1 < MAX_TREE_DEPTH {
            self.list(children, Some(at as u32));
        } else {
            self.reader.dropped += children.len();
        }
        let end = self.items.len();
        let own = &mut self.items[at];
        own.end = end as u32;
        own.expandable |= end > at + 1;
        Some(())
    }

    /// 读取 `item` 的文字字段 `key`，控制字符换成空格，最多保留 `max` 个字符。局部替换不允许
    /// 截断，超长时计为一次略去。
    fn text(&mut self, item: &Json, key: &str, max: usize) -> Option<String> {
        let text = item.get(key)?.as_str()?;
        if self.reader.strict && text.chars().nth(max).is_some() {
            self.reader.dropped += 1;
        }
        Some(plain(text, max, key == "tooltip"))
    }

    /// 读取分段的名称，返回全文和各段样式。长度限制与 [`Self::text`] 相同，段内的链接略去。
    fn spans(&mut self, list: &[Json]) -> (String, Box<[Span]>) {
        let mut rich = RichText::default();
        if !push_spans(&mut rich, list, MAX_ITEM_TEXT, false) && self.reader.strict {
            self.reader.dropped += 1;
        }
        (rich.text, rich.spans.into())
    }

    /// 读取 `item` 的图标：`icon` 优先于 `file`。
    fn icon(&mut self, item: &'j Json) -> Option<ItemIcon> {
        let named = item.get("icon").and_then(|value| {
            let name = value.as_str()?;
            if name == "winc:folder" {
                return Some(ItemIcon::Folder);
            }
            let known = self.known.entry(name).or_insert_with(|| {
                let at = u16::try_from(self.icons.len()).ok()?;
                let image = self.reader.icons.get(value)?;
                let Some(room) = self.room.checked_sub(image.bytes()) else {
                    self.reader.dropped += 1;
                    return None;
                };
                self.room = room;
                self.icons.push(image);
                Some(at)
            });
            known.map(ItemIcon::Image)
        });
        named.or_else(|| {
            let name = self.text(item, "file", MAX_ITEM_TEXT)?;
            (!name.is_empty()).then(|| ItemIcon::File(name.into()))
        })
    }
}
