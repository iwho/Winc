//! Agent 侧边栏专用的 Markdown 排版与绘制。
//!
//! 复用了 `winc_preview::markdown::parse` 的解析结果与 `winc_syntax` 语法高亮，
//! 在不改动 `winc-typeset`（编辑器 Markdown 预览内核样式）的前提下，针对窄侧边栏对话流
//! 单独定制标题比例、块间距、正文行高、行内代码胶囊、引用卡片与带语言头栏的代码块；
//! 表格、公式与 Mermaid 图则委托给 `winc_typeset` 处理。

use std::collections::{HashMap, HashSet};
use std::f32::consts::{FRAC_PI_2, PI};
use std::hash::Hash;

use cpui_render::{Color, Frame, Rect, Stroke};
use winc_preview::markdown::SoftBreaks;
use winc_typeset::{Item as Mark, LaidBlock, Memo};

use super::*;

pub(super) fn link_hit(raw: &str, explicit: bool) -> Option<Hit> {
    if raw.starts_with(winc_typeset::DETAILS) {
        return None;
    }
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
    /// 块内表格的复制按钮 `(rect, markdown, csv)`（块局部坐标）。
    table_copies: Vec<(Rect, std::sync::Arc<str>, std::sync::Arc<str>)>,
    /// 块内公式的复制按钮 `(rect, latex_source)`（块局部坐标）。
    math_copies: Vec<(Rect, std::sync::Arc<str>)>,
    /// 块内独立图片 `(rect, url, alt)`（本地路径或 `data:` URL，块局部坐标）。
    image_slots: Vec<(Rect, String, String)>,
}

impl RichBlock {
    pub(super) fn bottom(&self) -> f32 {
        self.top + self.laid.height
    }

    pub(super) fn text(&self) -> &str {
        &self.laid.text
    }

    pub(super) fn find_anchor(&self, anchor: &str) -> Option<(f32, f32)> {
        let wanted = anchor.trim_start_matches('#').to_lowercase();
        self.laid
            .anchors
            .iter()
            .find(|(id, _, _)| id.to_lowercase() == wanted)
            .map(|&(_, y, h)| (self.top + y, h))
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
#[allow(clippy::too_many_arguments)]
pub(super) fn layout(
    frame: &mut Frame<'_>,
    app: &App,
    text: &str,
    width: f32,
    old: Vec<RichBlock>,
    toggled: &HashSet<u64>,
    memo: &mut Memo,
    surface: Color,
    nowrap: bool,
) -> Vec<RichBlock> {
    let doc = winc_preview::markdown::parse_with(text, SoftBreaks::Joined);
    let headings = doc.headings();
    let mini_toc = (headings.len() >= 3 && text.len() > 200).then(|| {
        let mut md = format!(
            "<details>\n<summary>{}</summary>\n\n",
            t!("agent-toc-title", count = headings.len())
        );
        for (level, title, slug) in &headings {
            let indent = "  ".repeat(usize::from(level.saturating_sub(1)).min(3));
            md.push_str(&format!("{indent}- [{title}](#{slug})\n"));
        }
        md.push_str("\n</details>\n");
        winc_preview::markdown::parse_with(&md, SoftBreaks::Joined)
    });
    let all_blocks: Vec<(&winc_preview::markdown::Block, u64)> = mini_toc
        .iter()
        .flat_map(|toc| toc.blocks.iter().zip(toc.hashes.iter().copied()))
        .chain(doc.blocks.iter().zip(doc.hashes.iter().copied()))
        .collect();
    let base = app.fonts.ui;
    let p = &app.palette;
    let hash_color = |c: Color, h: &mut _| {
        c.r.to_bits().hash(h);
        c.g.to_bits().hash(h);
        c.b.to_bits().hash(h);
        c.a.to_bits().hash(h);
    };
    let memo_sig = winc_typeset::memo_key(|h| {
        base.to_bits().hash(h);
        width.to_bits().hash(h);
        nowrap.hash(h);
        p.dark.hash(h);
        hash_color(p.text, h);
        hash_color(p.text_muted, h);
        hash_color(p.accent, h);
        hash_color(surface, h);
    });
    memo.prepare(memo_sig);
    let mut cx = ChatTypeset {
        frame,
        app,
        base,
        style: ChatStyle::from_palette(&app.palette),
        memo,
        toggled,
        surface,
        nowrap,
        toggles: HashMap::new(),
        anchors: Vec::new(),
        table_copies: Vec::new(),
        math_copies: Vec::new(),
        image_slots: Vec::new(),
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
    let toggled_sig = {
        let mut ids: Vec<u64> = toggled.iter().copied().collect();
        ids.sort_unstable();
        winc_typeset::memo_key(|h| ids.hash(h))
    };
    let blocks: Vec<RichBlock> = all_blocks
        .into_iter()
        .map(|(block, raw_hash)| {
            let hash = winc_typeset::memo_key(|h| {
                raw_hash.hash(h);
                toggled_sig.hash(h);
            });
            let (margin_top, margin_bottom) = block_margins(block, base, false);
            if let Some(below) = prev_bottom {
                top += below.max(margin_top);
            }
            let (laid, table_offsets, table_copies, math_copies, image_slots) = match old.next() {
                Some(old) if old.hash == hash => (
                    old.laid,
                    old.table_offsets,
                    old.table_copies,
                    old.math_copies,
                    old.image_slots,
                ),
                _ => {
                    let laid = cx.lay_top_block(block, width, env);
                    let offsets = vec![0.0; laid.scrolls.len()];
                    let t_copies = std::mem::take(&mut cx.table_copies);
                    let m_copies = std::mem::take(&mut cx.math_copies);
                    let img_slots = std::mem::take(&mut cx.image_slots);
                    (laid, offsets, t_copies, m_copies, img_slots)
                }
            };
            let rich = RichBlock {
                hash,
                top,
                laid,
                table_offsets,
                table_copies,
                math_copies,
                image_slots,
            };
            top += rich.laid.height;
            prev_bottom = Some(margin_bottom);
            rich
        })
        .collect();
    cx.memo.sweep(blocks.iter().map(|b| b.laid.memo.as_ref()));
    blocks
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
    images: &HashMap<String, winc_typeset::ImageSlot>,
    pending_images: &mut Vec<String>,
    find_query: &str,
) {
    let block = &rich.laid;
    block.visible(clip.y - top, clip.bottom() - top, visible);
    // 记录代码块 / 引用块的内框范围（框内留白与短行右侧空白同样可轻松起选），
    // 并单独记录代码/图表矩形以禁止隐式 `split_whitespace` 把代码片段误判为文件链接。
    let mut box_bounds: Vec<Rect> = Vec::new();
    let mut code_bounds: Vec<Rect> = Vec::new();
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
                    code_bounds.push(r);
                }
            }
            Mark::Code {
                rect,
                diagram: true,
                ..
            } => {
                let r = Rect::new(left + rect.x, top + rect.y, rect.w, rect.h);
                if r.w > 0.0 && r.h > 0.0 {
                    code_bounds.push(r);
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
    // 按视觉行纵向区间重叠归桶，避免不同字号或上下标混排时基线取整错桶。
    let mut box_rows: Vec<(usize, f32, f32, usize, usize)> = Vec::new();
    let mut item_row: HashMap<usize, usize> = HashMap::new();
    if !box_bounds.is_empty() {
        for &index in visible.iter() {
            if let Mark::Text {
                x,
                baseline,
                font,
                span: Some(_),
                ..
            } = &block.items[index as usize]
            {
                let px = left + x;
                let py = top + baseline;
                let Some(box_idx) = box_bounds.iter().position(|b| b.contains(px, py)) else {
                    continue;
                };
                let metrics = actions.frame.metrics(*font);
                let y0 = py - metrics.ascent;
                let y1 = py + metrics.descent;
                let idx = index as usize;
                if let Some(pos) = box_rows.iter().position(|&(b, ry0, ry1, _, _)| {
                    b == box_idx && y0 < ry1 && y1 > ry0
                }) {
                    let row = &mut box_rows[pos];
                    row.1 = row.1.min(y0);
                    row.2 = row.2.max(y1);
                    row.3 = row.3.min(idx);
                    row.4 = row.4.max(idx);
                    item_row.insert(idx, pos);
                } else {
                    let pos = box_rows.len();
                    box_rows.push((box_idx, y0, y1, idx, idx));
                    item_row.insert(idx, pos);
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
                    let mut hit_x = left + x;
                    let mut hit_w = 0.0;
                    if let Some(&row_pos) = item_row.get(&(index as usize)) {
                        let (box_idx, _, _, first_i, last_i) = box_rows[row_pos];
                        let box_r = box_bounds[box_idx];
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
                if !find_query.is_empty() && !text.is_empty() {
                    let hay = text.to_lowercase();
                    let needle = find_query.to_lowercase();
                    let mut search_at = 0usize;
                    while let Some(rel) = hay[search_at..].find(&needle) {
                        let byte_start = search_at + rel;
                        let byte_end = byte_start + needle.len();
                        let dx = actions.frame.measure(*font, &text[..byte_start]);
                        let mw = actions.frame.measure(*font, &text[byte_start..byte_end]);
                        let metrics = actions.frame.metrics(*font);
                        let mr = Rect::new(
                            left + x + dx,
                            top + baseline - metrics.ascent,
                            mw.max(2.0),
                            metrics.ascent + metrics.descent,
                        );
                        actions.frame.rect_clipped_compat(
                            mr,
                            actions.app.palette.search_match,
                            2.0,
                            clip,
                        );
                        search_at = byte_end.max(search_at + 1);
                    }
                }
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
                if span.is_some()
                    && !code_bounds
                        .iter()
                        .any(|b| b.contains(left + x, top + baseline))
                {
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
                if let Some(id) = url
                    .strip_prefix(winc_typeset::DETAILS)
                    .and_then(|hex| u64::from_str_radix(hex, 16).ok())
                {
                    controls.push((
                        at(rect).intersect(clip),
                        Hit::ToggleMarkdownDetails(selection.card, id),
                    ));
                } else if url.starts_with('#') {
                    controls.push((
                        at(rect).intersect(clip),
                        Hit::JumpMarkdownAnchor(selection.card, url.to_string()),
                    ));
                } else if let Some(hit) = link_hit(url, true) {
                    controls.push((at(rect).intersect(clip), hit));
                }
            }
            Mark::Code {
                rect,
                text,
                diagram,
                command,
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
                let mut left_x = button.x - 4.0;
                let icon_size = 18.0;
                if *diagram {
                    if left_x - icon_size >= r.x + 8.0 {
                        let expand = Rect::new(left_x - icon_size, btn_y, icon_size, btn_h);
                        controls.push((expand, Hit::ExpandAgentDiagram(text.clone())));
                    }
                } else {
                    if left_x - icon_size >= r.x + 48.0 {
                        let wrap = Rect::new(left_x - icon_size, btn_y, icon_size, btn_h);
                        controls.push((wrap, Hit::ToggleAgentCodeWrap));
                        left_x = wrap.x - 2.0;
                    }
                    if *command && left_x - icon_size >= r.x + 48.0 {
                        let run = Rect::new(left_x - icon_size, btn_y, icon_size, btn_h);
                        controls.push((run, Hit::RunAgentCode(text.clone())));
                    }
                }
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
        crate::view::preview::markdown::table::draw_table_fades(
            false,
            actions.frame,
            &actions.app.palette,
            table,
            rect,
            rich.table_offsets[i],
            clip,
        );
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
    for (ir, url, alt) in &rich.image_slots {
        let r = Rect::new(left + ir.x, top + ir.y, ir.w, ir.h);
        if r.bottom() < clip.y || r.y > clip.bottom() {
            continue;
        }
        let p = &actions.app.palette;
        match images.get(url) {
            Some(winc_typeset::ImageSlot::Ready {
                picture: Some(pic), ..
            }) => {
                let scale = (r.w / pic.width.max(1) as f32)
                    .min(r.h / pic.height.max(1) as f32)
                    .min(1.0);
                let dw = (pic.width as f32 * scale).round().max(1.0) as u32;
                let dh = (pic.height as f32 * scale).round().max(1.0) as u32;
                let pixels = pic.render(dw, dh);
                actions.frame.pixels(
                    (r.x, r.y),
                    pixels.width,
                    pixels.height,
                    &pixels.rgba,
                    clip,
                );
                let img_rect = Rect::new(r.x, r.y, pixels.width as f32, pixels.height as f32);
                controls.push((img_rect, Hit::OpenAgentImage(url.clone())));
            }
            Some(winc_typeset::ImageSlot::Loading) => {
                actions
                    .frame
                    .rect_clipped_compat(r, p.text.alpha(0.05), 6.0, clip);
                ui_text_small(
                    actions.frame,
                    actions.app,
                    r.x + 8.0,
                    r,
                    alt,
                    p.text_muted,
                    r.intersect(clip),
                );
            }
            Some(winc_typeset::ImageSlot::Failed) | Some(winc_typeset::ImageSlot::Ready { .. }) => {
                actions
                    .frame
                    .rect_clipped_compat(r, p.text.alpha(0.04), 6.0, clip);
                ui_text_small(
                    actions.frame,
                    actions.app,
                    r.x + 8.0,
                    r,
                    alt,
                    p.text_muted,
                    r.intersect(clip),
                );
            }
            None => {
                if !pending_images.iter().any(|u| u == url) {
                    pending_images.push(url.clone());
                }
                actions
                    .frame
                    .rect_clipped_compat(r, p.text.alpha(0.05), 6.0, clip);
                ui_text_small(
                    actions.frame,
                    actions.app,
                    r.x + 8.0,
                    r,
                    alt,
                    p.text_muted,
                    r.intersect(clip),
                );
            }
        }
    }
    for (tr, md, csv) in &rich.table_copies {
        let r = Rect::new(left + tr.x, top + tr.y, tr.w, tr.h);
        if r.bottom() >= clip.y && r.y <= clip.bottom() {
            let btn_h = 16.0;
            let md_w = 28.0;
            let csv_w = 32.0;
            let csv_rect = Rect::new(r.right() - csv_w - 2.0, r.y + 2.0, csv_w, btn_h);
            let md_rect = Rect::new(csv_rect.x - md_w - 3.0, csv_rect.y, md_w, btn_h);
            controls.push((csv_rect, Hit::CopyLabeled("CSV", csv.clone())));
            controls.push((md_rect, Hit::CopyLabeled("MD", md.clone())));
        }
    }
    for (mr, tex) in &rich.math_copies {
        let r = Rect::new(left + mr.x, top + mr.y, mr.w, mr.h);
        if r.bottom() >= clip.y && r.y <= clip.bottom() {
            let btn_w = 42.0;
            let btn_h = 16.0;
            let btn = Rect::new(r.right() - btn_w - 4.0, r.y + 2.0, btn_w, btn_h);
            controls.push((btn, Hit::CopyLabeled("LaTeX", tex.clone())));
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
            Hit::CopyLabeled(label, text) => {
                let is_copied = matches!(copied, Some(CopiedTarget::Code(code)) if code.as_ref() == text.as_ref());
                draw_compact_copy_chip(actions, rect, clip, label, hit, is_copied);
            }
            Hit::CopyQuote(text) => {
                let is_copied = matches!(copied, Some(CopiedTarget::Quote(quote)) if quote.as_ref() == text.as_ref());
                draw_quote_copy_button(actions, rect, clip, hit, is_copied);
            }
            Hit::ToggleAgentCodeWrap => {
                draw_code_icon_button(
                    actions,
                    rect,
                    clip,
                    hit,
                    !actions.app.state.markdown_code_nowrap,
                    icons::code_wrap,
                );
            }
            Hit::RunAgentCode(_) => {
                draw_code_icon_button(actions, rect, clip, hit, false, icons::play);
            }
            Hit::ExpandAgentDiagram(_) => {
                draw_code_icon_button(actions, rect, clip, hit, false, icons::expand);
            }
            _ => actions.hits.push((clipped, hit)),
        }
    }
}

/// 在表格/公式右上角绘制紧凑的 `MD` / `CSV` / `LaTeX` 复制胶囊按钮。
fn draw_compact_copy_chip(
    actions: &mut Actions<'_, '_, '_>,
    rect: Rect,
    clip: Rect,
    label: &str,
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
    let bg = if copied {
        p.git_added.alpha(0.18)
    } else if hovered {
        p.hover
    } else {
        p.group_bg.alpha(0.88)
    };
    actions
        .frame
        .rect_clipped_compat(rect, bg, RADIUS_ROW, clip);
    let fg = if copied {
        p.git_added
    } else if hovered {
        p.text
    } else {
        p.text_muted
    };
    let text = if copied { "✓" } else { label };
    let tw = actions
        .frame
        .measure_compat(AgentFont::Ui, actions.app.fonts.ui_small, text);
    let x = rect.x + ((rect.w - tw) / 2.0).max(2.0);
    ui_text_small(
        actions.frame,
        actions.app,
        x,
        rect,
        text,
        fg,
        hit_rect,
    );
    actions.hits.push((hit_rect, hit));
}

/// 在代码块/图表头栏绘制紧凑的 18×18 图标按钮。
fn draw_code_icon_button(
    actions: &mut Actions<'_, '_, '_>,
    rect: Rect,
    clip: Rect,
    hit: Hit,
    active: bool,
    icon: fn(&mut Frame<'_>, (f32, f32), Color, Rect),
) {
    let p = actions.app.palette.clone();
    let hit_rect = rect.intersect(clip);
    if hit_rect.w <= 0.0 || hit_rect.h <= 0.0 {
        return;
    }
    let (mx, my) = actions.app.mouse();
    let hovered = actions.app.cursor_inside() && hit_rect.contains(mx, my);
    if active {
        actions
            .frame
            .rect_clipped_compat(rect, p.accent.alpha(0.14), RADIUS_ROW, clip);
    } else if hovered {
        actions
            .frame
            .rect_clipped_compat(rect, p.hover, RADIUS_ROW, clip);
    }
    let color = if active {
        p.accent
    } else if hovered {
        p.text
    } else {
        p.text_muted
    };
    icon(actions.frame, center(rect), color, hit_rect);
    actions.hits.push((hit_rect, hit));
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
        assert!(link_hit(&format!("{}1a2b", winc_typeset::DETAILS), true).is_none());
    }

    #[test]
    fn table_serializers_escape_markdown_pipes_and_csv_quotes() {
        use winc_preview::markdown::{Align, Inline};
        let cell = |t: &str| Inline {
            text: t.to_owned(),
            ..Inline::default()
        };
        let rows = vec![
            vec![cell("Name"), cell("Note")],
            vec![cell("a|b"), cell("hello, \"world\"")],
        ];
        assert_eq!(
            flow::format_table_markdown(&[Align::Left, Align::Right], &rows),
            "| Name | Note |\n| :--- | ---: |\n| a\\|b | hello, \"world\" |"
        );
        assert_eq!(
            flow::format_table_csv(&rows),
            "Name,Note\na|b,\"hello, \"\"world\"\"\""
        );
    }

    #[test]
    fn fence_info_extracts_language_and_optional_file_path() {
        assert_eq!(flow::parse_fence_info("rust:src/main.rs"), ("rust", Some("src/main.rs")));
        assert_eq!(flow::parse_fence_info("ts title=\"foo.ts\""), ("ts", Some("foo.ts")));
        assert_eq!(flow::parse_fence_info("c++"), ("c++", None));
        assert_eq!(flow::parse_fence_info(""), ("", None));
    }

    #[test]
    fn code_tabs_expand_to_four_column_stops_preserving_token_colors() {
        let a = Color::hex(0x111111);
        let b = Color::hex(0x222222);
        let c = Color::hex(0x333333);
        let chars: Vec<char> = "\tx\t\ty".chars().collect();
        let colors = vec![a, b, a, c, b];
        let (out_chars, out_colors) = flow::expand_code_tabs(&chars, &colors);
        let expanded: String = out_chars.iter().collect();
        assert_eq!(expanded, "    x       y");
        assert_eq!(&out_colors[0..4], &[a, a, a, a]);
        assert_eq!(out_colors[4], b);
        assert_eq!(&out_colors[5..8], &[a, a, a]);
        assert_eq!(&out_colors[8..12], &[c, c, c, c]);
        assert_eq!(out_colors[12], b);
    }
}
