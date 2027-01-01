//! 把 Markdown 预览选区及源码渲染为兼容 Word / `PowerPoint` / Office 的富文本 HTML。

use std::fmt::Write;

use super::{Alert, Align, Block, IMAGE_MARK, Inline, Item, Run, Style, parse};

const HTML_META: &str = r#"<meta charset="utf-8">"#;
const PARAGRAPH_STYLE: &str = "margin: 0 0 10px 0; line-height: 1.6;";
const HEADING_SCALES: [&str; 6] = ["2em", "1.5em", "1.25em", "1em", "0.875em", "0.85em"];
const CODE_BLOCK_STYLE: &str = "font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: 0.9em; background-color: #f6f8fa; padding: 12px; border-radius: 6px; border: 1px solid #d0d7de; white-space: pre-wrap;";
const INLINE_CODE_STYLE: &str = "font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: 0.9em; background-color: #f6f8fa; padding: 2px 4px; border-radius: 3px;";
const QUOTE_STYLE: &str =
    "margin: 0 0 10px 0; padding: 4px 12px; border-left: 4px solid #d0d7de; color: #57606a;";
const LIST_STYLE: &str = "margin: 0 0 10px 0; padding-left: 2em;";
const RULE_STYLE: &str = "border: 0; border-top: 1px solid #d0d7de; margin: 16px 0;";
const TABLE_STYLE: &str = "border-collapse: collapse; border: 1px solid #d0d7de;";
const TH_STYLE_PREFIX: &str =
    "border: 1px solid #d0d7de; padding: 6px 13px; font-weight: bold; background-color: #f6f8fa;";
const TD_STYLE_PREFIX: &str = "border: 1px solid #d0d7de; padding: 6px 13px;";
const MARK_STYLE: &str = "background-color: #fff8c5;";

/// 把 Markdown 源码 `source` 渲染为带 `<meta charset="utf-8">` 和内联样式的富文本 HTML。
///
/// 仅包含一段无任何格式样式的纯文本时返回 `None`，保留纯文本复制。
pub fn markdown_source_rich_html(source: &str) -> Option<String> {
    let parsed = parse(source);
    blocks_to_rich_html(&parsed.blocks)
}

/// 把块切片 `blocks` 渲染为带 `<meta charset="utf-8">` 和内联样式的富文本 HTML。
///
/// 空切片或仅含一段无任何格式样式的纯文本段落时返回 `None`，保留纯文本复制。
pub fn blocks_to_rich_html(blocks: &[Block]) -> Option<String> {
    if blocks.is_empty() {
        return None;
    }
    if let [Block::Paragraph(inline)] = blocks
        && !inline_has_style(inline)
    {
        return None;
    }
    let mut out = String::from(HTML_META);
    for block in blocks {
        write_block(&mut out, block);
    }
    Some(out)
}

/// 针对只读预览中落在单个 `Block::Table` 内部的字符选区 `(rel_from, rel_to)`（相对该表格块
/// 排版文本起点的字符偏移），若选区跨越多格（或选满单格表），输出对应行列切片的富文本 HTML；
/// 仅在多格表的单个单元格内选词时返回 `None`，保留纯文本复制。
fn table_selection_to_html(
    aligns: &[Align],
    rows: &[Vec<Inline>],
    head: bool,
    rel_from: usize,
    rel_to: usize,
) -> Option<String> {
    let (sliced_aligns, sliced_rows, sliced_head) =
        slice_table(aligns, rows, head, rel_from, rel_to, false)?;
    let mut out = String::from(HTML_META);
    write_table(&mut out, &sliced_aligns, &sliced_rows, sliced_head);
    Some(out)
}

/// 针对只读预览中落在单个 `block` 内部的字符选区 `(rel_from, rel_to)`，输出对应的富文本 HTML。
///
/// 仅选中无格式的纯文本片段时返回 `None`，保留纯文本复制。
pub fn block_selection_to_html(block: &Block, rel_from: usize, rel_to: usize) -> Option<String> {
    if rel_from >= rel_to {
        return None;
    }
    match block {
        Block::Table(aligns, rows, head) => {
            if let Some(html) = table_selection_to_html(aligns, rows, *head, rel_from, rel_to) {
                return Some(html);
            }
            let inline = slice_single_table_cell(rows, rel_from, rel_to)?;
            if !inline_has_style(&inline) {
                return None;
            }
            let mut out = String::from(HTML_META);
            write_inline(&mut out, &inline);
            Some(out)
        }
        Block::Paragraph(inline) => {
            let (emitted, _) = inline_char_metrics(inline, false);
            let sliced = slice_inline(inline, rel_from, rel_to);
            if sliced.text.is_empty() {
                return None;
            }
            let full = rel_from == 0 && rel_to >= emitted;
            if full {
                let mut out = String::from(HTML_META);
                write_paragraph(&mut out, &sliced);
                return Some(out);
            }
            if !inline_has_style(&sliced) {
                return None;
            }
            let mut out = String::from(HTML_META);
            write_inline(&mut out, &sliced);
            Some(out)
        }
        Block::Heading(level, inline) => {
            let (emitted, _) = inline_char_metrics(inline, false);
            let sliced = slice_inline(inline, rel_from, rel_to);
            if sliced.text.is_empty() {
                return None;
            }
            let mut out = String::from(HTML_META);
            if rel_from == 0 && rel_to >= emitted {
                write_heading(&mut out, *level, &sliced);
            } else {
                let level = (*level).clamp(1, 6);
                let scale = HEADING_SCALES[level as usize - 1];
                let color = if level == 6 { " color: #57606a;" } else { "" };
                let _ = write!(
                    out,
                    r#"<span style="font-size: {scale}; font-weight: 600;{color}">"#
                );
                write_inline(&mut out, &sliced);
                out.push_str("</span>");
            }
            Some(out)
        }
        Block::Code { lang, text, .. } => {
            let total = text.chars().count();
            let sliced = slice_chars(text, rel_from, rel_to);
            if sliced.is_empty() {
                return None;
            }
            let mut out = String::from(HTML_META);
            if (rel_from == 0 && rel_to >= total) || sliced.contains('\n') {
                write_code_block(&mut out, lang, &sliced);
            } else {
                let _ = write!(out, r#"<code style="{INLINE_CODE_STYLE}">"#);
                write_escaped(&mut out, &sliced);
                out.push_str("</code>");
            }
            Some(out)
        }
        _ => {
            let sliced = slice_block(block, rel_from, rel_to)?;
            let mut out = String::from(HTML_META);
            write_block(&mut out, &sliced);
            Some(out)
        }
    }
}

/// 将 `block` 按相对排版字符偏移 `[from, to)` 裁切；无可见内容时返回 `None`。
pub fn slice_block(block: &Block, from: usize, to: usize) -> Option<Block> {
    if from >= to {
        return None;
    }
    match block {
        Block::Paragraph(inline) => {
            let sliced = slice_inline(inline, from, to);
            (!sliced.text.is_empty()).then_some(Block::Paragraph(sliced))
        }
        Block::Heading(level, inline) => {
            let sliced = slice_inline(inline, from, to);
            (!sliced.text.is_empty()).then_some(Block::Heading(*level, sliced))
        }
        Block::Code { lang, text, map } => {
            let sliced = slice_chars(text, from, to);
            (!sliced.is_empty()).then(|| Block::Code {
                lang: lang.clone(),
                text: sliced,
                map: map.clone(),
            })
        }
        Block::Quote(alert, inner) => {
            let mut cursor = 0usize;
            let mut keep_alert = None;
            if let Some(kind) = alert {
                let len = alert_title(*kind).chars().count() + 1;
                if from < len && to > 0 {
                    keep_alert = Some(*kind);
                }
                cursor = len;
            }
            let sliced = slice_blocks(inner, from, to, cursor);
            (!sliced.is_empty() || keep_alert.is_some()).then_some(Block::Quote(keep_alert, sliced))
        }
        Block::List(start, items) => {
            let mut cursor = 0usize;
            let mut out = Vec::new();
            let mut first_kept = None;
            for (idx, item) in items.iter().enumerate() {
                let len = blocks_char_len(&item.blocks);
                let end = cursor + len;
                if from < end && to > cursor {
                    let inner = slice_blocks(&item.blocks, from, to, cursor);
                    if !inner.is_empty() {
                        if first_kept.is_none() {
                            first_kept = Some(idx);
                        }
                        out.push(Item {
                            task: item.task,
                            task_source: item.task_source,
                            blocks: inner,
                            bare: item.bare,
                        });
                    }
                }
                cursor = end;
            }
            let new_start = start.map(|n| n + first_kept.unwrap_or(0) as u64);
            (!out.is_empty()).then_some(Block::List(new_start, out))
        }
        Block::Table(aligns, rows, head) => {
            let (sliced_aligns, sliced_rows, sliced_head) =
                slice_table(aligns, rows, *head, from, to, true)?;
            Some(Block::Table(sliced_aligns, sliced_rows, sliced_head))
        }
        Block::Math(tex, source) => {
            let sliced = slice_chars(tex, from, to);
            (!sliced.is_empty()).then_some(Block::Math(sliced, *source))
        }
        Block::Rule(at) => Some(Block::Rule(*at)),
        Block::Footnote(label, inner) => {
            let sliced = slice_blocks(inner, from, to, 0);
            (!sliced.is_empty()).then(|| Block::Footnote(label.clone(), sliced))
        }
        Block::Details {
            open,
            summary,
            blocks,
        } => {
            let (sum_emitted, sum_nl) = inline_char_metrics(summary, false);
            let sum_total = sum_emitted + sum_nl;
            let sliced_summary = if from < sum_total && to > 0 {
                slice_inline(summary, from, to)
            } else {
                Inline::default()
            };
            let inner = slice_blocks(blocks, from, to, sum_total);
            if sliced_summary.text.is_empty() && inner.is_empty() {
                return None;
            }
            Some(Block::Details {
                open: *open,
                summary: sliced_summary,
                blocks: inner,
            })
        }
    }
}

fn slice_blocks(blocks: &[Block], from: usize, to: usize, mut cursor: usize) -> Vec<Block> {
    let mut out = Vec::new();
    for block in blocks {
        let len = block_char_len(block);
        let end = cursor + len;
        if from < end && to > cursor {
            let rel_from = from.saturating_sub(cursor);
            let rel_to = (to - cursor).min(len);
            if let Some(sliced) = slice_block(block, rel_from, rel_to) {
                out.push(sliced);
            }
        }
        cursor = end;
    }
    out
}

fn blocks_char_len(blocks: &[Block]) -> usize {
    blocks.iter().map(block_char_len).sum()
}

fn block_char_len(block: &Block) -> usize {
    match block {
        Block::Paragraph(inline) | Block::Heading(_, inline) => {
            let (emitted, nl) = inline_char_metrics(inline, false);
            emitted + nl
        }
        Block::Code { text, .. } => text.chars().count() + 1,
        Block::Quote(alert, inner) => {
            let title_len = alert.map_or(0, |kind| alert_title(kind).chars().count() + 1);
            title_len + blocks_char_len(inner)
        }
        Block::List(_, items) => items.iter().map(|i| blocks_char_len(&i.blocks)).sum(),
        Block::Table(_, rows, _) => rows
            .iter()
            .flat_map(|row| row.iter())
            .map(|cell| {
                let (emitted, nl) = inline_char_metrics(cell, true);
                emitted + nl
            })
            .sum(),
        Block::Math(tex, _) => {
            let len = tex.chars().count();
            len + usize::from(len > 0 && !tex.ends_with('\n'))
        }
        Block::Rule(_) => 0,
        Block::Footnote(_, inner) => blocks_char_len(inner),
        Block::Details {
            summary, blocks, ..
        } => {
            let (emitted, nl) = inline_char_metrics(summary, false);
            emitted + nl + blocks_char_len(blocks)
        }
    }
}

fn for_each_visible_run(inline: &Inline, mut f: impl FnMut(&str, Style)) {
    if inline.runs.is_empty() {
        if !inline.text.is_empty() {
            f(&inline.text, Style::default());
        }
        return;
    }
    for (range, style) in inline.runs() {
        if style.has(Style::SYNTAX) {
            continue;
        }
        if let Some(slice) = inline.text.get(range)
            && !slice.is_empty()
        {
            f(slice, style);
        }
    }
}

fn inline_has_style(inline: &Inline) -> bool {
    if inline.align != Align::None {
        return true;
    }
    let mut styled = false;
    for_each_visible_run(inline, |slice, style| {
        if !styled && slice != "\n" && has_visible_style(style) {
            styled = true;
        }
    });
    styled
}

fn has_visible_style(style: Style) -> bool {
    style.link > 0
        || style.color > 0
        || style.background > 0
        || style.has(Style::STRONG)
        || style.has(Style::EMPHASIS)
        || style.has(Style::CODE)
        || style.has(Style::STRIKE)
        || style.has(Style::UNDERLINE)
        || style.has(Style::MARK)
        || style.has(Style::SMALL)
        || style.has(Style::SUP)
        || style.has(Style::SUB)
        || style.has(Style::NOTE)
}

/// 计算 `inline` 经 `winc-typeset` 排版后的 `(可见字符数, 末尾自动补换行数)`。
///
/// `IMAGE_MARK` 不写入排版纯文本；`empty_needs_nl` 为 `true`（表格单元格）时，既无文字又无
/// 图片的空单元格仍会由 `end_paragraph` 补 1 个换行。
fn inline_char_metrics(inline: &Inline, empty_needs_nl: bool) -> (usize, usize) {
    let mut emitted = 0usize;
    let mut last_ch = None;
    let mut has_image = false;
    for_each_visible_run(inline, |slice, _| {
        for ch in slice.chars() {
            if ch == IMAGE_MARK {
                has_image = true;
            } else {
                emitted += 1;
                last_ch = Some(ch);
            }
        }
    });
    let trailing_nl = if emitted == 0 {
        usize::from(empty_needs_nl && !has_image)
    } else {
        usize::from(last_ch != Some('\n'))
    };
    (emitted, trailing_nl)
}

fn slice_inline(inline: &Inline, from: usize, to: usize) -> Inline {
    if from >= to || inline.text.is_empty() {
        return Inline::default();
    }
    let mut out_text = String::new();
    let mut out_runs: Vec<Run> = Vec::new();
    let mut out_images = Vec::new();
    let mut cursor = 0usize;
    let mut image_index = 0usize;

    for_each_visible_run(inline, |slice, style| {
        for ch in slice.chars() {
            if ch == IMAGE_MARK {
                if cursor >= from
                    && cursor < to
                    && let Some(img) = inline.images.get(image_index)
                {
                    out_text.push(IMAGE_MARK);
                    out_images.push(img.clone());
                    push_styled_run(&mut out_runs, out_text.len(), style);
                }
                image_index += 1;
            } else {
                if cursor >= from && cursor < to {
                    out_text.push(ch);
                    push_styled_run(&mut out_runs, out_text.len(), style);
                }
                cursor += 1;
            }
        }
    });

    Inline {
        text: out_text,
        runs: out_runs,
        links: inline.links.clone(),
        link_titles: inline.link_titles.clone(),
        colors: inline.colors.clone(),
        images: out_images,
        align: inline.align,
        ..Inline::default()
    }
}

fn push_styled_run(runs: &mut Vec<Run>, end: usize, style: Style) {
    match runs.last_mut() {
        Some(last) if last.style == style => last.end = end,
        _ => runs.push(Run { end, style }),
    }
}

fn slice_chars(text: &str, from: usize, to: usize) -> String {
    text.chars()
        .skip(from)
        .take(to.saturating_sub(from))
        .collect()
}

fn slice_table(
    aligns: &[Align],
    rows: &[Vec<Inline>],
    head: bool,
    rel_from: usize,
    rel_to: usize,
    allow_single_cell: bool,
) -> Option<(Vec<Align>, Vec<Vec<Inline>>, bool)> {
    if rows.is_empty() || rel_from >= rel_to {
        return None;
    }
    let mut cursor = 0usize;
    let mut min_row = usize::MAX;
    let mut max_row = 0usize;
    let mut min_col = usize::MAX;
    let mut max_col = 0usize;
    let mut hit_cells = 0usize;
    let total_cells: usize = rows.iter().map(Vec::len).sum();

    for (r, row) in rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            let (emitted, trailing_nl) = inline_char_metrics(cell, true);
            let start = cursor;
            let end = start + emitted;
            let span_end = end + trailing_nl;
            let hit = if emitted == 0 {
                rel_from < span_end && rel_to > start
            } else {
                rel_from < end && rel_to > start
            };
            if hit {
                min_row = min_row.min(r);
                max_row = max_row.max(r);
                min_col = min_col.min(c);
                max_col = max_col.max(c);
                hit_cells += 1;
            }
            cursor = span_end;
        }
    }

    if hit_cells == 0 || (!allow_single_cell && hit_cells == 1 && total_cells > 1) {
        return None;
    }

    let sliced_aligns: Vec<Align> = (min_col..=max_col)
        .map(|c| aligns.get(c).copied().unwrap_or_default())
        .collect();
    let sliced_rows: Vec<Vec<Inline>> = (min_row..=max_row)
        .map(|r| {
            let row = &rows[r];
            (min_col..=max_col)
                .map(|c| row.get(c).cloned().unwrap_or_default())
                .collect()
        })
        .collect();
    let sliced_head = head && min_row == 0;
    Some((sliced_aligns, sliced_rows, sliced_head))
}

fn slice_single_table_cell(rows: &[Vec<Inline>], rel_from: usize, rel_to: usize) -> Option<Inline> {
    let mut cursor = 0usize;
    for row in rows {
        for cell in row {
            let (emitted, trailing_nl) = inline_char_metrics(cell, true);
            let start = cursor;
            let end = start + emitted;
            let span_end = end + trailing_nl;
            if rel_from < end && rel_to > start {
                return Some(slice_inline(
                    cell,
                    rel_from.saturating_sub(start),
                    (rel_to - start).min(emitted),
                ));
            }
            cursor = span_end;
        }
    }
    None
}

fn alert_title(alert: Alert) -> &'static str {
    match alert {
        Alert::Note => "Note",
        Alert::Tip => "Tip",
        Alert::Important => "Important",
        Alert::Warning => "Warning",
        Alert::Caution => "Caution",
    }
}

fn alert_color(alert: Alert) -> &'static str {
    match alert {
        Alert::Note => "#0969da",
        Alert::Tip => "#1a7f37",
        Alert::Important => "#8250df",
        Alert::Warning => "#9a6700",
        Alert::Caution => "#cf222e",
    }
}

fn align_name(align: Align) -> Option<&'static str> {
    match align {
        Align::None => None,
        Align::Left => Some("left"),
        Align::Center => Some("center"),
        Align::Right => Some("right"),
    }
}

fn write_paragraph(out: &mut String, inline: &Inline) {
    let _ = write!(out, r#"<p style="{PARAGRAPH_STYLE}"#);
    if let Some(a) = align_name(inline.align) {
        let _ = write!(out, " text-align: {a};");
    }
    out.push_str(r#"">"#);
    write_inline(out, inline);
    out.push_str("</p>");
}

fn write_heading(out: &mut String, level: u8, inline: &Inline) {
    let level = level.clamp(1, 6);
    let scale = HEADING_SCALES[level as usize - 1];
    let border = if level <= 2 {
        " padding-bottom: 0.3em; border-bottom: 1px solid #d0d7de;"
    } else {
        ""
    };
    let color = if level == 6 { " color: #57606a;" } else { "" };
    let _ = write!(
        out,
        r#"<h{level} style="font-size: {scale}; font-weight: 600; margin: 16px 0 8px 0;{border}{color}"#
    );
    if let Some(a) = align_name(inline.align) {
        let _ = write!(out, " text-align: {a};");
    }
    out.push_str(r#"">"#);
    write_inline(out, inline);
    let _ = write!(out, "</h{level}>");
}

fn write_code_block(out: &mut String, lang: &str, text: &str) {
    let _ = write!(out, r#"<pre style="{CODE_BLOCK_STYLE}">"#);
    if lang.is_empty() {
        out.push_str("<code>");
    } else {
        out.push_str(r#"<code class="language-"#);
        write_escaped(out, lang);
        out.push_str(r#"">"#);
    }
    write_escaped(out, text);
    out.push_str("</code></pre>");
}

fn write_block(out: &mut String, block: &Block) {
    match block {
        Block::Paragraph(inline) => write_paragraph(out, inline),
        Block::Heading(level, inline) => write_heading(out, *level, inline),
        Block::Code { lang, text, .. } => write_code_block(out, lang, text),
        Block::Quote(alert, inner) => {
            match alert {
                Some(kind) => {
                    let color = alert_color(*kind);
                    let title = alert_title(*kind);
                    let _ = write!(
                        out,
                        r#"<blockquote style="margin: 0 0 10px 0; padding: 4px 12px; border-left: 4px solid {color};">"#
                    );
                    let _ = write!(
                        out,
                        r#"<p style="margin: 0 0 4px 0; font-weight: 600; color: {color};">{title}</p>"#
                    );
                }
                None => {
                    let _ = write!(out, r#"<blockquote style="{QUOTE_STYLE}">"#);
                }
            }
            for child in inner {
                write_block(out, child);
            }
            out.push_str("</blockquote>");
        }
        Block::List(start, items) => {
            match start {
                Some(1) => {
                    let _ = write!(out, r#"<ol style="{LIST_STYLE}">"#);
                }
                Some(n) => {
                    let _ = write!(out, r#"<ol start="{n}" style="{LIST_STYLE}">"#);
                }
                None => {
                    let _ = write!(out, r#"<ul style="{LIST_STYLE}">"#);
                }
            }
            for item in items {
                out.push_str("<li>");
                if let Some(checked) = item.task {
                    out.push_str(if checked { "[x] " } else { "[ ] " });
                }
                for child in &item.blocks {
                    write_block(out, child);
                }
                out.push_str("</li>");
            }
            out.push_str(if start.is_some() { "</ol>" } else { "</ul>" });
        }
        Block::Table(aligns, rows, head) => {
            write_table(out, aligns, rows, *head);
        }
        Block::Math(tex, _) => {
            let _ = write!(
                out,
                r#"<p style="{PARAGRAPH_STYLE}"><code style="{INLINE_CODE_STYLE}">"#
            );
            write_escaped(out, tex);
            out.push_str("</code></p>");
        }
        Block::Rule(_) => {
            let _ = write!(out, r#"<hr style="{RULE_STYLE}">"#);
        }
        Block::Footnote(_, inner) => {
            for child in inner {
                write_block(out, child);
            }
        }
        Block::Details {
            summary, blocks, ..
        } => {
            out.push_str("<details><summary>");
            write_inline(out, summary);
            out.push_str("</summary>");
            for child in blocks {
                write_block(out, child);
            }
            out.push_str("</details>");
        }
    }
}

fn write_table(out: &mut String, aligns: &[Align], rows: &[Vec<Inline>], head: bool) {
    if rows.is_empty() {
        return;
    }
    let cols = rows
        .iter()
        .map(Vec::len)
        .max()
        .unwrap_or(0)
        .max(aligns.len());
    let _ = write!(out, r#"<table style="{TABLE_STYLE}">"#);
    let body_start = if head {
        out.push_str("<thead><tr>");
        write_cells(out, &rows[0], cols, aligns, true);
        out.push_str("</tr></thead>");
        1
    } else {
        0
    };
    if body_start < rows.len() {
        out.push_str("<tbody>");
        for row in &rows[body_start..] {
            out.push_str("<tr>");
            write_cells(out, row, cols, aligns, false);
            out.push_str("</tr>");
        }
        out.push_str("</tbody>");
    }
    out.push_str("</table>");
}

fn write_cells(out: &mut String, row: &[Inline], cols: usize, aligns: &[Align], header: bool) {
    let tag = if header { "th" } else { "td" };
    let base = if header {
        TH_STYLE_PREFIX
    } else {
        TD_STYLE_PREFIX
    };
    for col in 0..cols {
        let align = aligns.get(col).copied().unwrap_or_default();
        match align_name(align) {
            Some(a) => {
                let _ = write!(
                    out,
                    r#"<{tag} align="{a}" style="{base} text-align: {a};">"#
                );
            }
            None => {
                let _ = write!(out, r#"<{tag} style="{base}">"#);
            }
        }
        if let Some(cell) = row.get(col) {
            write_inline(out, cell);
        }
        let _ = write!(out, "</{tag}>");
    }
}

fn write_inline(out: &mut String, inline: &Inline) {
    if inline.text.is_empty() {
        return;
    }
    let mut image_index = 0usize;
    for_each_visible_run(inline, |slice, style| {
        let link = style
            .link
            .checked_sub(1)
            .and_then(|i| inline.links.get(i as usize));
        let fg = style
            .color
            .checked_sub(1)
            .and_then(|i| inline.colors.get(i as usize));
        let bg = style
            .background
            .checked_sub(1)
            .and_then(|i| inline.colors.get(i as usize));
        let has_span = fg.is_some() || bg.is_some();

        if let Some(url) = link {
            out.push_str(r#"<a href=""#);
            write_escaped(out, url);
            out.push_str(r#"">"#);
        }
        if has_span {
            out.push_str(r#"<span style=""#);
            if let Some([r, g, b, _]) = fg {
                let _ = write!(out, "color: #{r:02x}{g:02x}{b:02x};");
            }
            if let Some([r, g, b, _]) = bg {
                if fg.is_some() {
                    out.push(' ');
                }
                let _ = write!(out, "background-color: #{r:02x}{g:02x}{b:02x};");
            }
            out.push_str(r#"">"#);
        }
        if style.has(Style::STRONG) {
            out.push_str("<strong>");
        }
        if style.has(Style::EMPHASIS) {
            out.push_str("<em>");
        }
        if style.has(Style::STRIKE) {
            out.push_str("<del>");
        }
        if style.has(Style::UNDERLINE) {
            out.push_str("<u>");
        }
        if style.has(Style::MARK) {
            let _ = write!(out, r#"<mark style="{MARK_STYLE}">"#);
        }
        if style.has(Style::SMALL) {
            out.push_str("<small>");
        }
        if style.has(Style::SUP) || style.has(Style::NOTE) {
            out.push_str("<sup>");
        }
        if style.has(Style::SUB) {
            out.push_str("<sub>");
        }
        if style.has(Style::CODE) {
            let _ = write!(out, r#"<code style="{INLINE_CODE_STYLE}">"#);
        }

        write_inline_text(out, slice, &inline.images, &mut image_index);

        if style.has(Style::CODE) {
            out.push_str("</code>");
        }
        if style.has(Style::SUB) {
            out.push_str("</sub>");
        }
        if style.has(Style::SUP) || style.has(Style::NOTE) {
            out.push_str("</sup>");
        }
        if style.has(Style::SMALL) {
            out.push_str("</small>");
        }
        if style.has(Style::MARK) {
            out.push_str("</mark>");
        }
        if style.has(Style::UNDERLINE) {
            out.push_str("</u>");
        }
        if style.has(Style::STRIKE) {
            out.push_str("</del>");
        }
        if style.has(Style::EMPHASIS) {
            out.push_str("</em>");
        }
        if style.has(Style::STRONG) {
            out.push_str("</strong>");
        }
        if has_span {
            out.push_str("</span>");
        }
        if link.is_some() {
            out.push_str("</a>");
        }
    });
}

fn write_inline_text(
    out: &mut String,
    text: &str,
    images: &[super::Image],
    image_index: &mut usize,
) {
    for ch in text.chars() {
        match ch {
            '\n' => out.push_str("<br>"),
            IMAGE_MARK => {
                if let Some(img) = images.get(*image_index) {
                    write_escaped(out, &img.alt);
                }
                *image_index += 1;
            }
            other => write_escaped_char(out, other),
        }
    }
}

fn write_escaped(out: &mut String, text: &str) {
    for ch in text.chars() {
        write_escaped_char(out, ch);
    }
}

fn write_escaped_char(out: &mut String, ch: char) {
    match ch {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        '"' => out.push_str("&quot;"),
        '\'' => out.push_str("&#39;"),
        other => out.push(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_gfm_table_with_alignment_and_inline_formatting() {
        let md = "| Name | Score | Notes |\n| :--- | :---: | ---: |\n| **Alice** | `100` | *great* & [doc](https://example.com) |\n| ~~Bob~~ | 90 | a < b |\n";
        let html = markdown_source_rich_html(md).expect("should render table html");
        assert!(html.starts_with(HTML_META));
        assert!(html.contains("<table "));
        assert!(html.contains("<thead><tr>"));
        assert!(html.contains(r#"align="left""#));
        assert!(html.contains(r#"align="center""#));
        assert!(html.contains(r#"align="right""#));
        assert!(html.contains("<strong>Alice</strong>"));
        assert!(html.contains(&format!(r#"<code style="{INLINE_CODE_STYLE}">100</code>"#)));
        assert!(html.contains("<em>great</em> &amp; <a href=\"https://example.com\">doc</a>"));
        assert!(html.contains("<del>Bob</del>"));
        assert!(html.contains("a &lt; b"));
    }

    #[test]
    fn partial_table_selection_preserves_header_and_respects_boundaries() {
        let parsed = parse("| A | B |\n|---|---|\n| foo | bar |\n");
        let Block::Table(aligns, rows, head) = &parsed.blocks[0] else {
            panic!("expected table");
        };
        // Cell 0 ("A\n") 0..2, Cell 1 ("B\n") 2..4, Cell 2 ("foo\n") 4..8, Cell 3 ("bar\n") 8..12
        assert!(table_selection_to_html(aligns, rows, *head, 4, 7).is_none());
        // Starting on cell 0's trailing '\n' (offset 1) into cell 1 must NOT pull cell 0 in.
        assert!(table_selection_to_html(aligns, rows, *head, 1, 3).is_none());
        // Header-only multi-cell selection keeps <thead>/<th>.
        let header_only =
            table_selection_to_html(aligns, rows, *head, 0, 3).expect("header-only table");
        assert!(header_only.contains("<thead><tr>"));
        assert!(!header_only.contains("foo"));
        // Multi-row selection includes header and body.
        let html = table_selection_to_html(aligns, rows, *head, 0, 8).expect("multi-cell table");
        assert!(html.contains("<thead><tr>"));
        assert!(html.contains("foo"));
    }

    #[test]
    fn rich_html_formats_blocks_and_slices_partial_selections() {
        assert!(markdown_source_rich_html("Just plain text.").is_none());

        let md = "# Title\n\nHello **bold** world.\n\n> [!NOTE]\n> Callout line.\n\n- one\n- two\n\n```rust\nlet x = 1;\nlet y = 2;\n```\n";
        let html = markdown_source_rich_html(md).expect("rich html");
        assert!(html.contains("<h1 "));
        assert!(html.contains("border-bottom: 1px solid #d0d7de;"));
        assert!(html.contains("<strong>bold</strong>"));
        assert!(html.contains("color: #0969da;"));
        assert!(html.contains("<ul "));
        assert!(html.contains(r#"<code class="language-rust">"#));

        let parsed = parse(md);
        // 段落 "Hello bold world." 中只选纯文本返回 None，选中加粗片段只含目标词。
        assert!(block_selection_to_html(&parsed.blocks[1], 0, 5).is_none());
        let bold_slice =
            block_selection_to_html(&parsed.blocks[1], 6, 10).expect("bold partial html");
        assert_eq!(bold_slice, format!("{HTML_META}<strong>bold</strong>"));
        // 标题部分选区使用带字号和粗细的 <span>。
        let heading_slice =
            block_selection_to_html(&parsed.blocks[0], 0, 3).expect("heading partial html");
        assert!(heading_slice.contains("<span style=\"font-size: 2em; font-weight: 600;\">Tit"));
        // 代码块单行部分选区使用行内 <code>，跨行选区保留 <pre><code>。
        let code_inline =
            block_selection_to_html(&parsed.blocks[4], 0, 5).expect("code inline slice");
        assert_eq!(
            code_inline,
            format!(r#"{HTML_META}<code style="{INLINE_CODE_STYLE}">let x</code>"#)
        );
        let code_multi =
            block_selection_to_html(&parsed.blocks[4], 0, 16).expect("code multi slice");
        assert!(code_multi.contains("<pre style="));
        assert!(code_multi.contains("language-rust"));
        // 列表和引用按偏移裁切。
        let list_slice = block_selection_to_html(&parsed.blocks[3], 4, 7).expect("list slice");
        assert!(list_slice.contains("two") && !list_slice.contains("one"));
        let quote_slice = block_selection_to_html(&parsed.blocks[2], 5, 12).expect("quote slice");
        assert!(quote_slice.contains("Callout") && !quote_slice.contains("Note"));
    }
}
