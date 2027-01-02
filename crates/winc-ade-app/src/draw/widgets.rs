//! 通用绘制组件、头像徽标、时间格式化与命中/文本工具。

use super::*;

pub(super) const REPO_FOLDER_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/></svg>"#;

pub(super) fn repository_badge_geometry(avatar: Rect, compact: bool) -> (Rect, f32) {
    if compact {
        let badge = Rect::new(avatar.x - 1.0, avatar.bottom() - 10.0, 11.0, 11.0);
        (badge, 6.5)
    } else {
        let badge = Rect::new(avatar.x - 1.5, avatar.bottom() - 12.5, 14.0, 14.0);
        (badge, 8.5)
    }
}

pub(super) fn draw_repository_badge(
    frame: &mut Frame<'_>,
    p: &Palette,
    avatar: Rect,
    compact: bool,
    clip: Rect,
) {
    let (badge, icon_size) = repository_badge_geometry(avatar, compact);
    let radius = badge.h * 0.5;
    let fill = p.sidebar_bg.alpha(if p.dark { 0.62 } else { 0.78 });
    let edge = if p.dark {
        Color::hex(0xFFFFFF).alpha(0.22)
    } else {
        Color::hex(0x000000).alpha(0.14)
    };
    frame.rect_clipped(badge, radius, fill, clip);
    frame.stroke_rounded(badge, radius, StrokeStyle::new(1.0), edge, clip);
    draw_mono_svg_icon(
        frame,
        "ade-bot-repo-folder",
        REPO_FOLDER_SVG,
        (badge.x + badge.w * 0.5, badge.y + badge.h * 0.5),
        icon_size,
        p.text,
        clip,
    );
}

pub(super) fn draw_home_icon(frame: &mut Frame<'_>, (cx, cy): (f32, f32), color: Color, clip: Rect) {
    let segs = [
        Stroke::Line(cx - 5.0, cy - 0.5, cx, cy - 5.0),
        Stroke::Line(cx, cy - 5.0, cx + 5.0, cy - 0.5),
        Stroke::Line(cx - 3.6, cy - 1.5, cx - 3.6, cy + 4.5),
        Stroke::Line(cx + 3.6, cy - 1.5, cx + 3.6, cy + 4.5),
        Stroke::Line(cx - 3.6, cy + 4.5, cx + 3.6, cy + 4.5),
    ];
    frame.stroke(&segs, 1.2, color, clip);
}

pub(super) fn draw_backend_glyph(
    frame: &mut Frame<'_>,
    _p: &Palette,
    _fonts: ShellFonts,
    backend: Backend,
    (cx, cy): (f32, f32),
    color: Color,
    clip: Rect,
) {
    draw_client_icon(frame, backend.key(), (cx, cy), 13.0, color, clip);
}

/// 与 `winc_theme::Palette::badges` 对应的徽章色槽数量（绘制时始终以 `p.badges.len()` 为准）。
pub(crate) const BADGE_COLOR_COUNT: usize = 10;

pub(crate) fn badge_slot_hash(key: &str, len: usize) -> usize {
    let mut hash: usize = 0;
    for b in key.bytes() {
        hash = hash.wrapping_mul(31).wrapping_add(b as usize);
    }
    hash % len.max(1)
}

/// 为项目列表分配互不撞色的徽章槽位（保留显式指定的槽位，未指定时跳过 `Home` 从路径哈希起取首个空闲色槽）。
pub(super) fn resolve_project_badge_colors(projects: &[ProjectRecord], len: usize) -> Vec<usize> {
    if len == 0 {
        return vec![0; projects.len()];
    }
    let mut taken = vec![false; len];
    let mut slots: Vec<Option<usize>> = projects
        .iter()
        .map(|proj| {
            if proj.name.eq_ignore_ascii_case("home") {
                return Some(0);
            }
            let slot = proj.color.map(usize::from).filter(|&c| c < len)?;
            taken[slot] = true;
            Some(slot)
        })
        .collect();
    for (proj, slot) in projects.iter().zip(&mut slots) {
        if slot.is_none() {
            let key = proj.root.to_string_lossy();
            let start = badge_slot_hash(&key, len);
            let chosen = (0..len)
                .map(|offset| (start + offset) % len)
                .find(|&candidate| !taken[candidate])
                .unwrap_or(start);
            taken[chosen] = true;
            *slot = Some(chosen);
        }
    }
    slots.into_iter().map(|s| s.unwrap_or(0)).collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_bot_avatar(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    name: &str,
    avatar: Option<&str>,
    color_slot: Option<u8>,
    rect: Rect,
    radius: f32,
    font_size: f32,
    clip: Rect,
) {
    let slot = color_slot
        .map(usize::from)
        .unwrap_or_else(|| badge_slot_hash(name, p.badges.len()));
    let (abg, afg) = p.badges[slot % p.badges.len()];
    frame.rect_clipped(rect, radius, abg, clip);
    if let Some(preset) = avatar.and_then(crate::avatars::find_bot_avatar) {
        let icon_size = (rect.w.min(rect.h) * 0.62).round().max(10.0);
        draw_mono_svg_icon(
            frame,
            preset.key,
            preset.svg,
            (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5),
            icon_size,
            afg,
            clip,
        );
    } else {
        let glyph = monogram(name);
        let gw = frame.measure(Font::ui(font_size).bold(), &glyph);
        frame.text(
            Font::ui(font_size).bold(),
            (
                rect.x + (rect.w - gw) * 0.5,
                fonts.ui_baseline(rect, font_size),
            ),
            &glyph,
            afg,
            clip,
        );
    }
}

pub(super) fn project_monogram(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
            if out.chars().count() == 2 {
                break;
            }
        }
    }
    if out.is_empty() { "P".to_owned() } else { out }
}

pub(super) fn monogram(name: &str) -> String {
    name.chars()
        .next()
        .map_or_else(|| "B".to_owned(), |c| c.to_string())
}

pub(super) fn format_relative_time(ts: u64, now: u64) -> String {
    if ts == 0 || now == 0 {
        return t!("ade-common-just-now").to_owned();
    }
    let diff = now.saturating_sub(ts);
    if diff < 60 {
        t!("ade-common-just-now").to_owned()
    } else if diff < 3600 {
        t!("ade-common-minutes-short", count = diff / 60)
    } else if diff < 86_400 {
        t!("ade-common-hours-short", count = diff / 3600)
    } else {
        t!("ade-common-days-short", count = diff / 86_400)
    }
}


pub(super) fn draw_surface(
    frame: &mut Frame<'_>,
    rect: Rect,
    fill: Color,
    edge: Color,
    radius: f32,
    clip: Rect,
) {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    frame.rect_clipped(rect, radius, edge, clip);
    frame.rect_clipped(rect.inset(1.0, 1.0), (radius - 1.0).max(0.0), fill, clip);
}

pub(super) fn draw_icon_btn(
    frame: &mut Frame<'_>,
    p: &Palette,
    rect: Rect,
    hover: (f32, f32),
    clip: Rect,
    draw_icon: impl FnOnce(&mut Frame<'_>, (f32, f32), Color, Rect),
) {
    let hovered = rect.contains(hover.0, hover.1);
    if hovered {
        frame.rect_clipped(rect, RADIUS_ROW, p.hover, clip);
    }
    draw_icon(
        frame,
        (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5),
        if hovered { p.text } else { p.text_muted },
        clip,
    );
}

pub(super) fn draw_tiny_icon(
    frame: &mut Frame<'_>,
    p: &Palette,
    rect: Rect,
    hover: (f32, f32),
    clip: Rect,
    draw_icon: impl FnOnce(&mut Frame<'_>, (f32, f32), Color, Rect),
) {
    let hovered = rect.contains(hover.0, hover.1);
    if hovered {
        frame.rect_clipped(rect, RADIUS_ROW - 1.0, p.hover, clip);
    }
    draw_icon(
        frame,
        (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5),
        if hovered { p.text } else { p.text_muted },
        clip,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_pill_button(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    rect: Rect,
    label: &str,
    primary: bool,
    hover: (f32, f32),
    clip: Rect,
) {
    let hovered = rect.contains(hover.0, hover.1);
    let bg = if primary {
        p.accent_fill
    } else if hovered {
        p.hover
    } else {
        p.group_bg
    };
    let fg = if primary { p.text_on_accent } else { p.text };
    if primary {
        frame.rect_clipped(rect, RADIUS_ROW, bg, clip);
    } else {
        draw_surface(frame, rect, bg, p.border.alpha(0.35), RADIUS_ROW, clip);
    }
    let tw = frame.measure(Font::ui(fonts.ui_small), label);
    frame.text(
        Font::ui(fonts.ui_small),
        (
            rect.x + (rect.w - tw) * 0.5,
            fonts.ui_baseline(rect, fonts.ui_small),
        ),
        label,
        fg,
        clip,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_text_field_single(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    rect: Rect,
    field: &TextField,
    placeholder: &str,
    focused: bool,
    preedit: Option<&str>,
    clip: Rect,
) -> Option<Rect> {
    let edge = if focused {
        p.accent.alpha(0.6)
    } else {
        p.border.alpha(0.4)
    };
    draw_surface(frame, rect, p.editor_bg, edge, RADIUS_ROW - 1.0, clip);
    let text = field.text();
    let display = if text.is_empty() && preedit.is_none() {
        placeholder
    } else {
        text
    };
    let color = if text.is_empty() && preedit.is_none() {
        p.text_dim
    } else {
        p.text
    };
    let tx = rect.x + 7.0;
    let baseline = fonts.ui_baseline(rect, fonts.ui_small);
    let _ = frame.text(
        Font::ui(fonts.ui_small),
        (tx, baseline),
        display,
        color,
        rect,
    );
    let mut cx = if text.is_empty() {
        tx
    } else {
        tx + frame.measure(
            Font::ui(fonts.ui_small),
            &text[..field.caret().min(text.len())],
        )
    };
    if let Some(ime) = preedit {
        cx = frame.text(
            Font::ui(fonts.ui_small),
            (cx, baseline),
            ime,
            p.accent,
            rect,
        );
    }
    if focused {
        let caret = Rect::new(cx, rect.y + 4.0, 1.5, (rect.h - 8.0).max(8.0));
        frame.rect_clipped(caret, 0.0, p.accent, clip);
        return Some(caret);
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_text_field_multiline(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    rect: Rect,
    field: &TextField,
    placeholder: &str,
    focused: bool,
    preedit: Option<&str>,
    clip: Rect,
) -> Option<Rect> {
    let line_h = fonts.ui_line_height.max(17.0);
    let tx = rect.x;
    let mut ty = rect.y;
    let text = field.text();
    if text.is_empty() && preedit.is_none() {
        frame.text(
            Font::ui(fonts.ui),
            (tx, ty + line_h - 4.0),
            placeholder,
            p.text_dim,
            clip,
        );
        if focused {
            let caret = Rect::new(tx, ty + 2.0, 1.5, line_h - 4.0);
            frame.rect_clipped(caret, 0.0, p.accent, clip);
            return Some(caret);
        }
        return None;
    }

    let caret_pos = field.caret().min(text.len());
    let before_caret = &text[..caret_pos];
    let caret_line_idx = before_caret.matches('\n').count();
    let caret_col_str = before_caret.rsplit('\n').next().unwrap_or("");
    let mut caret_rect = None;

    for (idx, line) in text.split('\n').enumerate() {
        if ty + line_h > rect.bottom() {
            break;
        }
        frame.text(
            Font::ui(fonts.ui),
            (tx, ty + line_h - 4.0),
            line,
            p.text,
            clip,
        );
        if focused && idx == caret_line_idx {
            let mut cx = tx + frame.measure(Font::ui(fonts.ui), caret_col_str);
            if let Some(ime) = preedit {
                cx = frame.text(
                    Font::ui(fonts.ui),
                    (cx, ty + line_h - 4.0),
                    ime,
                    p.accent,
                    clip,
                );
            }
            let c = Rect::new(cx, ty + 2.0, 1.5, line_h - 4.0);
            frame.rect_clipped(c, 0.0, p.accent, clip);
            caret_rect = Some(c);
        }
        ty += line_h;
    }
    caret_rect
}

pub(super) fn push_top_hit(out: &mut DrawOutput, rect: Rect, target: HitTarget) {
    if rect.y < DRAG_STRIP_HEIGHT {
        out.caption_excludes.push(rect);
    }
    out.hits.push(HitRegion { rect, target });
}

pub(super) fn push_hit(out: &mut DrawOutput, rect: Rect, clip: Rect, target: HitTarget) {
    let visible = rect.intersect(clip);
    if visible.w > 0.0 && visible.h > 0.0 {
        out.hits.push(HitRegion {
            rect: visible,
            target,
        });
    }
}

pub(super) fn ellipsize(frame: &mut Frame<'_>, text: &str, size: f32, max_w: f32) -> String {
    if frame.measure(Font::ui(size), text) <= max_w {
        return text.to_owned();
    }
    let ellipsis = "…";
    let mut out = String::new();
    for ch in text.chars() {
        let mut next = out.clone();
        next.push(ch);
        next.push_str(ellipsis);
        if frame.measure(Font::ui(size), &next) > max_w {
            break;
        }
        out.push(ch);
    }
    out.push_str(ellipsis);
    out
}

pub(super) fn wrap_lines(frame: &mut Frame<'_>, text: &str, size: f32, max_w: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for raw in text.split('\n') {
        if raw.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut cur = String::new();
        for ch in raw.chars() {
            let mut next = cur.clone();
            next.push(ch);
            if !cur.is_empty() && frame.measure(Font::ui(size), &next) > max_w {
                lines.push(cur);
                cur = String::new();
            }
            cur.push(ch);
        }
        lines.push(cur);
    }
    lines
}
