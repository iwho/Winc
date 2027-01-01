//! 竖向终端列表：纯会话树，间隔排列的条目与悬停关闭操作。拆分的标签展开成一组：一行写着
//! 有几个终端，下面按排列顺序每个终端一行，用树形连线连到上面，可以单独切换、关闭和重命名。

use super::*;
use crate::app::terminal::strip::LIST_GAP;
use winc_theme::TREE_ROW;

pub(super) fn draw_list(app: &mut App, frame: &mut Frame<'_>) {
    let Some(list) = app.terminal_tab_list() else {
        return;
    };
    let palette = std::sync::Arc::clone(&app.palette);
    let p = &*palette;
    let clip = list.intersect(app.active_terminal_dock_card());
    if p.terminal_bg != p.editor_bg {
        frame.surface(clip, p.editor_bg);
    }
    // 左边缘悬停或拖动时加深，与终端分栏的分隔线相同。
    let edge = match app.active_terminal_list_edge() == Some(app.terminal.group_at) {
        true => p.accent,
        false => p.separator,
    };
    frame.rect_clipped(Rect::new(list.x, list.y, 1.0, list.h), 0.0, edge, clip);
    let Some(rows) = app.terminal_tab_rows() else {
        return;
    };
    let area = rows.inset(TAB_GAP, 0.0);
    let clip = area.intersect(clip);
    if area.w <= 0.0 || area.h <= 0.0 {
        return;
    }
    let count = app.terminal.tabs.len();
    // 各条目的高度：拆分的标签多出它的各个终端那几行。
    let sizes: Vec<f32> = (app.terminal.tabs.iter())
        .map(|tab| group_rows(tab) as f32 * TREE_ROW)
        .collect();
    let offsets: Vec<f32> = std::iter::once(0.0)
        .chain(sizes.iter().scan(0.0, |y, h| {
            *y += h + LIST_GAP;
            Some(*y)
        }))
        .collect();
    let total = (offsets[count] - LIST_GAP).max(0.0);
    // 前台终端换了（切换标签、在组里换终端）时把它那一行滚进视野。
    let current = app.terminal.tab().map(|tab| (tab.id, count, area.h));
    let active = app.terminal.active;
    let focused_row = (app.terminal.tab())
        .filter(|tab| tab.pane_count() > 1)
        .map_or(0, |tab| 1 + tab.pane_at());
    let strip = &mut app.terminal.strip;
    strip.max_scroll = (total - area.h).max(0.0);
    let mut scroll = strip.scroll;
    if strip.revealed != current {
        strip.revealed = current;
        let top = offsets.get(active).copied().unwrap_or(0.0) + focused_row as f32 * TREE_ROW;
        scroll = scroll.min(top).max(top + TREE_ROW - area.h);
    }
    strip.scroll = scroll.clamp(0.0, strip.max_scroll);
    strip.sizes.clone_from(&sizes);
    strip.start = area.y - drawn_scroll(strip.scroll);

    let mut rename = app.terminal.rename.take();
    let dragged = app.dragged_terminal_tab();
    let mut lifted = None;
    for (i, offset) in offsets.iter().take(count).enumerate() {
        let id = app.terminal.tabs[i].id;
        if let Some((_, y)) = dragged.filter(|(dragged, _)| *dragged == id) {
            lifted = Some((i, y));
            continue;
        }
        let y = app.terminal.strip.start + offset;
        draw_entry(app, frame, i, (area, y), clip, rename.as_mut());
    }
    if let Some((i, y)) = lifted {
        let group = Rect::new(area.x, y, area.w, sizes[i]);
        frame.surface_clipped(group, RADIUS_ROW, p.editor_bg, clip);
        draw_entry(app, frame, i, (area, y), clip, rename.as_mut());
    }
    app.terminal.rename = rename;
}

/// 标签 `tab` 在列表里占几行：拆分的标签是一行组名加上每个终端一行。
fn group_rows(tab: &TermTab) -> usize {
    match tab.pane_count() {
        1 => 1,
        n => n + 1,
    }
}

/// 绘制第 `i` 个标签的条目：顶边在 `y`，宽同 `area`。没有拆分时是一行；拆分时是组名
/// 一行和各个终端的行。
fn draw_entry(
    app: &mut App,
    frame: &mut Frame<'_>,
    i: usize,
    (area, y): (Rect, f32),
    clip: Rect,
    mut rename: Option<&mut (u16, TextField)>,
) {
    let rows = group_rows(&app.terminal.tabs[i]);
    for offset in 0..rows {
        let row = Rect::new(area.x, y + offset as f32 * TREE_ROW, area.w, TREE_ROW);
        draw_row(
            app,
            frame,
            i,
            offset.checked_sub(1),
            row,
            clip,
            rename.as_deref_mut(),
        );
    }
}

/// 一个标签或它的一个分屏。组名行只显示悬停底色，选中底色和改名框都落在实际会话上。
fn draw_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    i: usize,
    pane: Option<usize>,
    row: Rect,
    clip: Rect,
    rename: Option<&mut (u16, TextField)>,
) {
    let (item, close_hit) = match pane {
        Some(at) => (HeaderHit::Pane(i, at), HeaderHit::ClosePane(i, at)),
        None => (HeaderHit::Tab(i), HeaderHit::Close(i)),
    };
    let hit = row.intersect(clip);
    app.hits.terminal.push((hit, item));
    if hit.w <= 0.0 || hit.h <= 0.0 {
        return;
    }
    let p = &*app.palette;
    let tab = &app.terminal.tabs[i];
    let count = tab.pane_count();
    let group = pane.is_none() && count > 1;
    let active = i == app.terminal.active && pane.is_none_or(|at| at == tab.pane_at());
    let hovered =
        matches!(app.pointer.hover, Hover::TerminalHeader(h) if h == item || h == close_hit);
    let (session, body) = if let Some(at) = pane {
        let Some(session) = tab.split_order().nth(at) else {
            return;
        };
        let body = draw_branch(frame, p, row, hit, at + 1 == count);
        (session, body)
    } else {
        (tab, row)
    };
    let selected = active && !group;
    if selected || hovered {
        frame.rect_clipped(
            body,
            RADIUS_ROW,
            if selected { p.selected } else { p.hover },
            hit,
        );
    }
    if let Some((_, field)) = rename.filter(|(id, _)| !group && *id == session.id) {
        let field_rect = body.inset(if pane.is_some() { 2.0 } else { 6.0 }, 2.0);
        let focused = app.focus == Focus::TerminalRename;
        let caret = frame.within(hit, |frame| {
            field_box(app, frame, field_rect, p.editor_bg, focused, false);
            draw_bar_field(app, frame, field_rect.inset(4.0, 0.0), field, "", focused)
        });
        if let Some(caret) = caret
            .map(|caret| caret.intersect(hit))
            .filter(|caret| caret.w > 0.0 && caret.h > 0.0)
        {
            app.ime.cursor = Some(caret);
        }
        return;
    }
    let mut icon_x = body.x + 8.0;
    let body_clip = body.intersect(hit);
    if let Some(at) = pane {
        let number = (at + 1).to_string();
        ui_text_small(frame, app, icon_x, body, &number, p.text_dim, body_clip);
        icon_x += frame.measure(Font::ui(app.fonts.ui_small), &number) + 6.0;
    }
    let center = (
        icon_x + icons::FILE_WIDTH / 2.0,
        icon_center_y(app, row, app.fonts.ui),
    );
    let icon = if group {
        tab.tab_icon(app, app.terminal_group_right())
    } else {
        session.pane_icon(app)
    };
    let right = body.right() - BUTTON_SMALL;
    let icon_clip = if hovered {
        Rect::new(body.x, body.y, (right - body.x).max(0.0), body.h).intersect(hit)
    } else {
        body_clip
    };
    draw_tab_icon(app, frame, icon, center, active, icon_clip);
    let left = icon_x + icons::FILE_WIDTH + 7.0;
    let text = Rect::new(left, row.y, (right - left).max(0.0), row.h);
    let color = if !group && session.ended.is_some() {
        p.text_dim
    } else if active {
        p.text
    } else {
        p.text_muted
    };
    let label = if group {
        Cow::Owned(t!("terminal-split-group", count = count))
    } else {
        Cow::Borrowed(session.label())
    };
    let label = truncate_end(frame, &label, app.fonts.ui, text.w);
    ui_text(frame, app, text.x, text, &label, color, text.intersect(hit));
    if hovered {
        let close = Rect::new(
            right,
            row.y + (row.h - BUTTON_SMALL) / 2.0,
            BUTTON_SMALL,
            BUTTON_SMALL,
        );
        let on = app.pointer.hover == Hover::TerminalHeader(close_hit);
        workspace::top_bar::draw_tab_close(frame, p, close, on, hit);
        app.hits
            .terminal
            .insert(0, (close.intersect(hit), close_hit));
    }
}

/// 在序号前绘制树形连线，返回右侧的行内容区域。
fn draw_branch(frame: &mut Frame<'_>, p: &Palette, row: Rect, clip: Rect, last: bool) -> Rect {
    let trunk = (row.x + 14.0).round();
    let cy = (row.y + row.h / 2.0).round();
    let bottom = if last { cy } else { row.bottom() };
    let guide = p.indent_guide;
    frame.rect_clipped(
        Rect::new(trunk, row.y, 1.0, bottom - row.y),
        0.0,
        guide,
        clip,
    );
    frame.rect_clipped(Rect::new(trunk, cy, 6.0, 1.0), 0.0, guide, clip);
    Rect::new(row.x + 22.0, row.y, (row.w - 22.0).max(0.0), row.h)
}
