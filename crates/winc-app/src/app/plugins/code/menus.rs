//! 插件给出的菜单：标注的菜单和页面节点的右键菜单共用同一格式。

use super::messages::{plain, valid_id};
use super::*;

/// 一个菜单最多的项数。
pub(super) const MAX_ITEMS: usize = 32;
/// 菜单项标题最多保留的字符数。
const MAX_TITLE: usize = 200;

/// 菜单中的一项，`I` 为图标的类型。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct MenuItem<I> {
    /// 选中时发回的标识。
    pub(in crate::app::plugins) id: Box<str>,
    pub(in crate::app::plugins) title: Box<str>,
    pub(in crate::app::plugins) icon: Option<I>,
    pub(in crate::app::plugins) disabled: bool,
}

/// 页面节点的右键菜单。
pub(crate) type PageMenu = Arc<[MenuItem<PageIcon>]>;

/// 菜单 `items` 占用的字节数，图标另计。
pub(in crate::app::plugins) fn bytes<I>(items: &[MenuItem<I>]) -> usize {
    let text = |item: &MenuItem<I>| item.id.len() + item.title.len();
    size_of_val(items) + items.iter().map(text).sum::<usize>()
}

/// 页面菜单的图标直接保存在菜单项中，内置图标不另占空间。
pub(in crate::app::plugins) fn page_bytes(menu: &PageMenu) -> usize {
    let svg = menu.iter().filter_map(|item| match &item.icon {
        Some(PageIcon::Svg(icon)) => Some(icon.bytes()),
        _ => None,
    });
    bytes(menu) + svg.sum::<usize>()
}

/// 读取菜单 `value`，以 `icon` 读取各项的图标。不是数组、项数过多或有一项无效时为 `None`。
pub(super) fn read<I>(
    value: &Json,
    mut icon: impl FnMut(&Json) -> Option<I>,
) -> Option<Box<[MenuItem<I>]>> {
    let items = value.as_array().filter(|items| items.len() <= MAX_ITEMS)?;
    let mut ids = std::collections::HashSet::with_capacity(items.len());
    items
        .iter()
        .map(|item| {
            let id = item.get("id")?.as_str()?;
            if !valid_id(id) || !ids.insert(id) {
                return None;
            }
            read_item(item, id, &mut icon)
        })
        .collect()
}

fn read_item<I>(
    item: &Json,
    id: &str,
    icon: impl FnMut(&Json) -> Option<I>,
) -> Option<MenuItem<I>> {
    let title = plain(item.get("title")?.as_str()?, MAX_TITLE, false);
    let title = title.trim();
    (!title.is_empty()).then_some(())?;
    Some(MenuItem {
        id: Box::from(id),
        title: Box::from(title),
        icon: optional(item, "icon", icon)?,
        disabled: optional(item, "disabled", Json::as_bool)?.unwrap_or_default(),
    })
}

/// 读取 `item` 中的可选字段 `key`，字段缺失或为 `null` 时返回 `Some(None)`，无效时返回 `None`。
pub(super) fn optional<'a, T>(
    item: &'a Json,
    key: &str,
    read: impl FnOnce(&'a Json) -> Option<T>,
) -> Option<Option<T>> {
    match item.get(key) {
        None | Some(Json::Null) => Some(None),
        Some(value) => read(value).map(Some),
    }
}
