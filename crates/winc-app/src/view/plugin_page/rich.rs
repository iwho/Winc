//! 带样式段落的绘制：色调底色、文字段的底色和字色、下划线、删除线和链接。终端色在绘制时按
//! 主题取色，并按终端的对比度设置调整到在底色上可读。

use super::*;
use crate::app::plugins::pages::SpanStyle;
use crate::plugin_page::{RichLines, TONE_PAD, rich_font, rich_line};
use winc_theme::readable;

/// 带色调的段落底色中色调所占的比例。
const TONE_TINT: f32 = 0.12;
/// 暗淡的文字向底色靠拢的比例。
const DIM: f32 = 0.5;

/// 在 `rect` 中绘制带样式的段落 `lines`，链接记入命中范围。
pub(super) fn draw_rich(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &RowPaint,
    lines: &RichLines,
    rect: Rect,
) {
    let (size, area) = (app.fonts.ui, paint.area);
    let under = match lines.tone {
        Some(tone) => {
            let fill = paint.base.mix(tone_color(app, tone), TONE_TINT);
            frame.rect_clipped(rect, 6.0, fill, area);
            fill
        }
        None => paint.base,
    };
    let pad = if lines.tone.is_some() { TONE_PAD } else { 0.0 };
    let line = rich_line(size, lines.mono);
    let (x, top) = (rect.x + pad, rect.y + pad);
    let clip = Rect::new(rect.x - 2.0, area.y, rect.w + 4.0, area.h).intersect(area);
    let skipped = ((area.y - top) / line).floor().max(0.0) as usize;
    let plain = SpanStyle::default();
    let focused = paint.ring_key().and_then(|key| lines.focused_span(key));
    for i in skipped..lines.len() {
        let row = Rect::new(x, top + i as f32 * line, rect.w - 2.0 * pad, line);
        if row.y >= area.bottom() {
            break;
        }
        let baseline = match lines.mono {
            true => {
                let m = frame.metrics(rich_font(size, true, &plain));
                super::super::baseline_in(row, m.ascent, m.descent)
            }
            false => ui_baseline(app, row, size),
        };
        for run in lines.runs(i) {
            if run.text.is_empty() {
                let font = rich_font(size, lines.mono, &plain);
                paint.highlight(
                    frame,
                    (font, "", run.start),
                    row,
                    clip,
                    app.palette.selection,
                );
                continue;
            }
            let style = lines.style(run.span).unwrap_or(&plain);
            let font = rich_font(size, lines.mono, style);
            let band = Rect::new(x + run.x, row.y, run.w, line);
            let behind = match style.bg {
                Some(bg) => {
                    let bg = bg.color(&app.palette);
                    frame.rect(band.intersect(clip), bg);
                    bg
                }
                None => under,
            };
            paint.highlight(
                frame,
                (font, run.text, run.start),
                band,
                clip,
                app.palette.selection,
            );
            let mono_click = lines.mono && matches!(style.link, Some(LinkTarget::Click(_)));
            let hovered = style.link.is_some()
                && app.pointer.hover == Hover::PluginPage(app.hits.plugin_page.len());
            let fg = if mono_click && hovered {
                app.palette.accent
            } else {
                text_color(app, lines, style, behind)
            };
            frame.text(font, (band.x, baseline), run.text, fg, clip);
            let underline = style.underline
                || style.link.is_some() && (!mono_click || hovered || focused == Some(run.span));
            let rules = (underline, style.strike);
            draw_rules(frame, band, (baseline, size), rules, fg, clip);
            let Some(target) = &style.link else {
                continue;
            };
            if focused == Some(run.span) {
                let ring = band.inset(-2.0, -1.0);
                let accent = app.palette.accent;
                super::super::dialog::focus_outline(
                    frame,
                    ring,
                    RADIUS_ROW + 2.0,
                    accent,
                    paint.ring,
                );
            }
            paint.push_link(app, band, target);
        }
    }
}

/// 给字号为 `size`、基线在 `baseline` 的文字 `band` 画上下划线和删除线。
pub(super) fn draw_rules(
    frame: &mut Frame<'_>,
    band: Rect,
    (baseline, size): (f32, f32),
    (underline, strike): (bool, bool),
    color: Color,
    clip: Rect,
) {
    if underline {
        let rule = Rect::new(band.x, (baseline + 2.0).round(), band.w, 1.0);
        frame.rect(rule.intersect(clip), color);
    }
    if strike {
        let middle = (baseline - size * 0.3).round();
        frame.rect(
            Rect::new(band.x, middle, band.w, 1.0).intersect(clip),
            color,
        );
    }
}

/// 样式为 `style` 的文字在底色 `behind` 上的字色。
///
/// 没有字色时链接用强调色，其余按段落用正文或次要颜色。
fn text_color(app: &App, lines: &RichLines, style: &SpanStyle, behind: Color) -> Color {
    let p = &app.palette;
    let plain = if style.link.is_some() {
        p.accent
    } else if lines.muted {
        p.text_muted
    } else {
        p.text
    };
    span_color(app, style, plain, behind)
}

/// 样式为 `style` 的文字段在底色 `behind` 上的字色，没有指定字色时用 `plain`。
///
/// 指定的字色按终端的对比度设置调整，暗淡的文字向底色靠拢。
pub(super) fn span_color(app: &App, style: &SpanStyle, plain: Color, behind: Color) -> Color {
    let fg = style.fg.map_or(plain, |fg| fg.color(&app.palette));
    let fg = if style.fg.is_some() || style.bg.is_some() {
        readable(fg, behind, app.terminal_contrast())
    } else {
        fg
    };
    match style.dim {
        true => behind.mix(fg, DIM),
        false => fg,
    }
}
