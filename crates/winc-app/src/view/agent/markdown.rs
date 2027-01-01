//! Agent 侧边栏专用的 Markdown 排版与绘制。
//!
//! 复用了 `winc_preview::markdown::parse` 的解析结果与 `winc_syntax` 语法高亮，
//! 在不改动 `winc-typeset`（编辑器 Markdown 预览内核样式）的前提下，针对窄侧边栏对话流
//! 单独定制标题比例、块间距、正文行高、行内代码胶囊、引用卡片与带语言头栏的代码块；
//! 表格、公式与 Mermaid 图则委托给 `winc_typeset` 处理。

use std::collections::{HashMap, HashSet};
use std::f32::consts::{FRAC_PI_2, PI};
use std::sync::Arc;

use cpui_render::{Color, Frame, Rect, Stroke};
use winc_preview::markdown::{Alert, Align, Block, IMAGE_MARK, Inline, Item as ListItem, Style};
use winc_typeset::{Colors, Cx, Env, Item as Mark, LaidBlock, Memo, Out, Span};

use super::*;

pub(super) fn link_hit(raw: &str, explicit: bool) -> Option<Hit> {
    if crate::system::openable_url(raw) {
        Some(Hit::OpenUrl(raw.to_owned()))
    } else {
        Link::parse(raw, explicit).map(|link| Hit::Open(link, false))
    }
}

/// 对话正文字号的行高系数（中英混排更舒展）。
const BODY_LINE: f32 = 1.6;
/// 标题行高系数。
const HEADING_LINE: f32 = 1.35;
/// 代码块外框圆角半径（逻辑像素）。
const CODE_RADIUS: f32 = 8.0;
/// 代码块顶部语言与复制栏高度（逻辑像素）。
const CODE_HEADER: f32 = 28.0;
/// 代码块正文水平内边距（逻辑像素）。
const CODE_PAD_X: f32 = 12.0;
/// 代码块正文垂直内边距（逻辑像素）。
const CODE_PAD_Y: f32 = 12.0;
/// 行内代码圆角半径（逻辑像素）。
const INLINE_CODE_RADIUS: f32 = 4.0;

/// 一个排好版的顶层 Markdown 块及其在消息卡片中的纵向偏移。
pub(super) struct RichBlock {
    hash: u64,
    pub(super) top: f32,
    pub(super) laid: LaidBlock,
    table_offsets: Vec<f32>,
}

impl RichBlock {
    pub(super) fn bottom(&self) -> f32 {
        self.top + self.laid.height
    }

    pub(super) fn text(&self) -> &str {
        &self.laid.text
    }

    pub(super) fn scroll_table(&mut self, table: usize, pixels: f32) {
        if let Some(offset) = self.table_offsets.get_mut(table)
            && let Some(scroller) = self.laid.scrolls.get(table)
        {
            *offset = (*offset + pixels).clamp(0.0, scroller.max());
        }
    }
}

/// 将一段 Markdown 文本排版为顶层块列表；内容未变的前缀块沿用旧的排版结果。
pub(super) fn layout(
    frame: &mut Frame<'_>,
    app: &App,
    text: &str,
    width: f32,
    old: Vec<RichBlock>,
) -> Vec<RichBlock> {
    let doc = winc_preview::markdown::parse(text);
    let base = app.fonts.ui;
    let mut memo = Memo::default();
    let mut cx = ChatTypeset {
        frame,
        app,
        base,
        style: ChatStyle::from_palette(&app.palette),
        memo: &mut memo,
        text: String::new(),
        chars: 0,
    };
    let env = BlockEnv {
        color: app.palette.text,
        depth: 0,
    };
    let mut top = 0.0;
    let mut prev_bottom: Option<f32> = None;
    let mut old = old.into_iter();
    doc.blocks
        .iter()
        .zip(doc.hashes)
        .map(|(block, hash)| {
            let (margin_top, margin_bottom) = block_margins(block, base, false);
            if let Some(below) = prev_bottom {
                top += below.max(margin_top);
            }
            let (laid, table_offsets) = match old.next() {
                Some(old) if old.hash == hash => (old.laid, old.table_offsets),
                _ => {
                    let laid = cx.lay_top_block(block, width, env);
                    let offsets = vec![0.0; laid.scrolls.len()];
                    (laid, offsets)
                }
            };
            let rich = RichBlock {
                hash,
                top,
                laid,
                table_offsets,
            };
            top += rich.laid.height;
            prev_bottom = Some(margin_bottom);
            rich
        })
        .collect()
}

/// 绘制一个排好版的 Markdown 顶层块，并记录其中的可选文字范围与可点击区域。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    actions: &mut Actions<'_, '_, '_>,
    rich: &RichBlock,
    left: f32,
    top: f32,
    clip: Rect,
    visible: &mut Vec<u32>,
    selection: &mut SelectionPaint,
    section: usize,
    fade: Option<StreamFade>,
    copied: Option<&CopiedTarget>,
) {
    let block = &rich.laid;
    block.visible(clip.y - top, clip.bottom() - top, visible);
    // 记录代码块 / 引用块的内框范围，使框内留白与短行右侧空白同样可轻松起选。
    let mut box_bounds: Vec<Rect> = Vec::new();
    for item in &block.items {
        match item {
            Mark::Code {
                rect,
                diagram: false,
                ..
            } => {
                let r = Rect::new(
                    left + rect.x + 1.0,
                    top + rect.y + CODE_HEADER,
                    (rect.w - 2.0).max(0.0),
                    (rect.h - CODE_HEADER - 1.0).max(0.0),
                );
                if r.w > 0.0 && r.h > 0.0 {
                    box_bounds.push(r);
                }
            }
            Mark::Quote { rect, .. } => {
                let r = Rect::new(
                    left + rect.x + 1.0,
                    top + rect.y + 1.0,
                    (rect.w - 2.0).max(0.0),
                    (rect.h - 2.0).max(0.0),
                );
                if r.w > 0.0 && r.h > 0.0 {
                    box_bounds.push(r);
                }
            }
            _ => {}
        }
    }
    let mut line_first_last: HashMap<i32, (usize, usize)> = HashMap::new();
    if !box_bounds.is_empty() {
        for &index in visible.iter() {
            if let Mark::Text {
                x,
                baseline,
                span: Some(_),
                ..
            } = &block.items[index as usize]
            {
                let px = left + x;
                let py = top + baseline;
                if box_bounds.iter().any(|b| b.contains(px, py)) {
                    let key = py.round() as i32;
                    line_first_last
                        .entry(key)
                        .and_modify(|pair| {
                            if index as usize > pair.1 {
                                pair.1 = index as usize;
                            }
                            if (index as usize) < pair.0 {
                                pair.0 = index as usize;
                            }
                        })
                        .or_insert((index as usize, index as usize));
                }
            }
        }
    }
    let mut controls = Vec::new();
    for &index in visible.iter() {
        let item = &block.items[index as usize];
        let table = block
            .scrolls
            .iter()
            .enumerate()
            .find(|(_, table)| table.items.contains(&index));
        let clip = table.map_or(clip, |(_, table)| {
            let r = table.rect;
            clip.intersect(Rect::new(
                left + r.x,
                top + r.y,
                r.w,
                r.h - winc_typeset::SCROLL_BAR_ROOM,
            ))
        });
        let left = table.map_or(left, |(i, _)| left - rich.table_offsets[i]);
        let at = |r: &Rect| Rect::new(left + r.x, top + r.y, r.w, r.h);
        match item {
            Mark::Text {
                x,
                baseline,
                text,
                font,
                color,
                span,
            } => {
                if let Some(span) = span {
                    let metrics = actions.frame.metrics(*font);
                    // 适当上下扩展命中高度，消除行间选择死区，同时对有边框代码块/引用块的首尾片段扩展到内框边缘。
                    let pad_y = (font.size * 0.25).clamp(2.0, 4.0);
                    let run_y = top + baseline - metrics.ascent - pad_y;
                    let run_h = metrics.ascent + metrics.descent + pad_y * 2.0;
                    let py = top + baseline;
                    let mut hit_x = left + x;
                    let mut hit_w = 0.0;
                    if let Some(box_r) = box_bounds.iter().find(|b| b.contains(left + x, py))
                        && let Some(&(first_i, last_i)) = line_first_last.get(&(py.round() as i32))
                    {
                        let idx = index as usize;
                        let adv_w: f32 = span.advances.iter().sum();
                        if idx == first_i {
                            hit_x = box_r.x;
                        }
                        if idx == last_i {
                            hit_w = (box_r.right() - hit_x).max(0.0);
                        } else if idx == first_i {
                            hit_w = (left + x + adv_w - hit_x).max(0.0);
                        }
                    }
                    let rect = Rect::new(hit_x, run_y, hit_w, run_h);
                    selection.run(
                        actions.frame,
                        actions.app,
                        section,
                        span.start,
                        left + x,
                        rect,
                        clip,
                        span.advances.clone(),
                        rich.text(),
                        rich.text().trim_end_matches(['\r', '\n']).chars().count(),
                    );
                }
                let (base, advances): (usize, &[f32]) = span
                    .as_ref()
                    .map_or((0, &[]), |span| (span.start, span.advances.as_ref()));
                draw_stream_text(
                    actions.frame,
                    *font,
                    left + x,
                    top + baseline,
                    text,
                    base,
                    advances,
                    *color,
                    clip,
                    fade,
                );
                if span.is_some() {
                    for word in text.split_whitespace() {
                        if let Some(hit) = link_hit(word, false) {
                            let index = word.as_ptr() as usize - text.as_ptr() as usize;
                            let dx = actions.frame.measure(*font, &text[..index]);
                            let width = actions.frame.measure(*font, word);
                            let r = Rect::new(
                                left + x + dx,
                                top + baseline - font.size,
                                width,
                                font.size + 3.0,
                            )
                            .intersect(clip);
                            controls.push((r, hit));
                        }
                    }
                }
            }
            Mark::Fill {
                rect,
                color,
                radius,
            } => actions
                .frame
                .rect_clipped_compat(at(rect), *color, *radius, clip),
            Mark::Corners { rect, color, radii } => {
                actions
                    .frame
                    .rect_corners_compat(at(rect), *color, *radii, clip)
            }
            Mark::Check { rect, checked, .. } => crate::view::preview::typeset_items::draw_check(
                actions.frame,
                &actions.app.palette,
                at(rect),
                *checked,
                clip,
            ),
            Mark::Path {
                strokes,
                width,
                color,
                ..
            } => {
                let moved: Vec<_> = strokes
                    .iter()
                    .map(|&s| winc_typeset::shift(s, left, top))
                    .collect();
                actions.frame.stroke(&moved, *width, *color, clip);
            }
            Mark::Polygon { points, color, .. } => {
                let moved: Vec<_> = points.iter().map(|&(x, y)| (left + x, top + y)).collect();
                actions.frame.polygon(&moved, *color, clip);
            }
            Mark::Link { rect, url, .. } => {
                if let Some(hit) = link_hit(url, true) {
                    controls.push((at(rect).intersect(clip), hit));
                }
            }
            Mark::Code {
                rect,
                text,
                diagram,
                ..
            } => {
                let r = at(rect);
                let label = t!("agent-copy-code");
                let text_w = actions
                    .frame
                    .measure_compat(AgentFont::Ui, actions.app.fonts.ui_small, label)
                    .ceil();
                let btn_w = (text_w + 26.0).min((r.w - 12.0).max(0.0));
                let btn_h = 18.0;
                let btn_y = if *diagram {
                    r.y + 4.0
                } else {
                    r.y + (CODE_HEADER - btn_h) / 2.0
                };
                let button = Rect::new(r.right() - btn_w - 6.0, btn_y, btn_w, btn_h);
                controls.push((button, Hit::CopyCode(text.clone())));
            }
            Mark::Quote { rect, text } if !text.is_empty() => {
                let r = at(rect);
                let size = 20.0;
                let btn_y = r.y + ((r.h.min(28.0) - size) / 2.0).max(3.0);
                let button = Rect::new(r.right() - size - 4.0, btn_y, size, size);
                controls.push((button, Hit::CopyQuote(text.clone())));
            }
            _ => {}
        }
    }
    for (i, table) in block.scrolls.iter().enumerate() {
        let r = table.rect;
        let rect = Rect::new(left + r.x, top + r.y, r.w, r.h);
        let max = table.max();
        let visible = rect.intersect(clip);
        if max <= 0.0 || visible.w <= 0.0 || visible.h <= 0.0 {
            continue;
        }
        let target = [selection.card, section, i];
        selection.table_hits.push((visible, target));

        let room = winc_typeset::SCROLL_BAR_ROOM;
        let y = rect.bottom() - room;
        let thumb = (r.w * r.w / table.content).max(12.0).min(r.w);
        let travel = r.w - thumb;
        if travel <= 0.0 {
            continue;
        }
        let scale = max / travel;
        let x = rect.x + rich.table_offsets[i] / scale;
        actions.frame.rect_clipped_compat(
            Rect::new(x, y + (room - 4.0) / 2.0, thumb, 4.0),
            actions.app.palette.border,
            2.0,
            clip,
        );
        let hit = Rect::new(x, y, thumb, room).intersect(clip);
        if hit.w > 0.0 && hit.h > 0.0 {
            actions
                .hits
                .push((hit, Hit::DragTableScrollbar(target, scale)));
        }
    }
    for (rect, hit) in controls.into_iter().rev() {
        let clipped = rect.intersect(clip);
        if clipped.w <= 0.0 || clipped.h <= 0.0 {
            continue;
        }
        match &hit {
            Hit::CopyCode(text) => {
                // 刚复制的代码块把复制图标和文字换成对勾与「已复制」。
                let is_copied = matches!(copied, Some(CopiedTarget::Code(code)) if code.as_ref() == text.as_ref());
                draw_code_copy_button(actions, rect, clip, hit, is_copied);
            }
            Hit::CopyQuote(text) => {
                let is_copied = matches!(copied, Some(CopiedTarget::Quote(quote)) if quote.as_ref() == text.as_ref());
                draw_quote_copy_button(actions, rect, clip, hit, is_copied);
            }
            _ => actions.hits.push((clipped, hit)),
        }
    }
}

/// 在引用块右上角绘制紧凑的 20×20 复制图标按钮。
fn draw_quote_copy_button(
    actions: &mut Actions<'_, '_, '_>,
    rect: Rect,
    clip: Rect,
    hit: Hit,
    copied: bool,
) {
    let p = actions.app.palette.clone();
    let hit_rect = rect.intersect(clip);
    if hit_rect.w <= 0.0 || hit_rect.h <= 0.0 {
        return;
    }
    let (mx, my) = actions.app.mouse();
    let hovered = actions.app.cursor_inside() && hit_rect.contains(mx, my);
    if hovered {
        actions
            .frame
            .rect_clipped_compat(rect, p.hover, RADIUS_ROW, clip);
    }
    let color = if hovered || copied {
        p.text
    } else {
        p.text_muted
    };
    let pos = center(rect);
    if copied {
        icons::done(actions.frame, pos, p.git_added, hit_rect);
    } else {
        draw_copy_icon(actions.frame, pos, color, hit_rect);
    }
    actions.hits.push((hit_rect, hit));
}

/// 在代码块头栏右侧绘制紧凑的「复制」按钮（带复制图标，不破坏头栏高度）。
fn draw_code_copy_button(
    actions: &mut Actions<'_, '_, '_>,
    rect: Rect,
    clip: Rect,
    hit: Hit,
    copied: bool,
) {
    let p = actions.app.palette.clone();
    let hit_rect = rect.intersect(clip);
    if hit_rect.w <= 0.0 || hit_rect.h <= 0.0 {
        return;
    }
    let (mx, my) = actions.app.mouse();
    let hovered = actions.app.cursor_inside() && hit_rect.contains(mx, my);
    if hovered {
        actions
            .frame
            .rect_clipped_compat(rect, p.hover, RADIUS_ROW, clip);
    }
    let color = if hovered || copied {
        p.text
    } else {
        p.text_muted
    };
    let cy = center(rect).1;
    let icon_x = rect.x + 8.5;
    if copied {
        icons::done(actions.frame, (icon_x, cy), p.git_added, hit_rect);
    } else {
        draw_copy_icon(actions.frame, (icon_x, cy), color, hit_rect);
    }
    let label_area = Rect::new(rect.x + 18.0, rect.y, (rect.w - 22.0).max(0.0), rect.h);
    if label_area.w > 4.0 {
        let label = ellipsize(
            actions.frame,
            if copied {
                t!("agent-copied")
            } else {
                t!("agent-copy-code")
            },
            actions.app.fonts.ui_small,
            label_area.w,
        );
        ui_text_small(
            actions.frame,
            actions.app,
            label_area.x,
            label_area,
            &label,
            color,
            label_area.intersect(clip),
        );
    }
    actions.hits.push((hit_rect, hit));
}

/// Agent 侧边栏专用的紧凑复制图标（约 9×8.5 逻辑像素），视觉高度与时间等次要文字接近。
pub(super) fn draw_copy_icon(
    frame: &mut Frame<'_>,
    (cx, cy): (f32, f32),
    color: Color,
    clip: Rect,
) {
    let (width, height, r, shift, stroke) = (7.0, 6.5, 0.9, 2.0, 1.1);
    let (x, y) = (
        cx - width / 2.0 + shift / 2.0,
        cy - height / 2.0 + shift / 2.0,
    );
    let front = [
        Stroke::Line(x + r, y, x + width - r, y),
        Stroke::Arc(x + width - r, y + r, r, -FRAC_PI_2, 0.0),
        Stroke::Line(x + width, y + r, x + width, y + height - r),
        Stroke::Arc(x + width - r, y + height - r, r, 0.0, FRAC_PI_2),
        Stroke::Line(x + width - r, y + height, x + r, y + height),
        Stroke::Arc(x + r, y + height - r, r, FRAC_PI_2, PI),
        Stroke::Line(x, y + height - r, x, y + r),
        Stroke::Arc(x + r, y + r, r, -PI, -FRAC_PI_2),
    ];
    frame.stroke(&front, stroke, color, clip);
    let (bx, by) = (x - shift, y - shift);
    let back = [
        Stroke::Line(x - 0.8, by + height, bx + r, by + height),
        Stroke::Arc(bx + r, by + height - r, r, FRAC_PI_2, PI),
        Stroke::Line(bx, by + height - r, bx, by + r),
        Stroke::Arc(bx + r, by + r, r, -PI, -FRAC_PI_2),
        Stroke::Line(bx + r, by, bx + width - r, by),
        Stroke::Arc(bx + width - r, by + r, r, -FRAC_PI_2, 0.0),
        Stroke::Line(bx + width, by + r, bx + width, y - 0.8),
    ];
    frame.stroke(&back, stroke, color, clip);
}

/// Agent 对话 Markdown 的配色集合，由当前 Winc 主题的 [`Palette`] 派生。
mod flow;
use flow::{BlockEnv, ChatStyle, ChatTypeset, block_margins};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_links_distinguish_web_urls_from_project_paths() {
        assert!(matches!(
            link_hit("https://example.com/docs", true),
            Some(Hit::OpenUrl(url)) if url == "https://example.com/docs"
        ));
        assert!(matches!(
            link_hit("mailto:support@winc.si", true),
            Some(Hit::OpenUrl(url)) if url == "mailto:support@winc.si"
        ));
        assert!(matches!(
            link_hit("src/main.rs:2", true),
            Some(Hit::Open(_, false))
        ));
        assert!(link_hit("file://host/unsafe", true).is_none());
    }
}
