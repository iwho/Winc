//! 模态框、上下文菜单与额度浮层绘制。

use super::*;

pub(super) const BOT_MODAL_PROMPT_LINES: usize = 3;
pub(super) const BOT_MODAL_TOP_PAD: f32 = 14.0;
pub(super) const BOT_MODAL_BOTTOM_PAD: f32 = 14.0;
pub(super) const BOT_MODAL_HEADER_STEP: f32 = 32.0;
pub(super) const BOT_MODAL_NAME_STEP: f32 = 58.0;
pub(super) const BOT_MODAL_AVATAR_STEP: f32 = 18.0 + 38.0;
pub(super) const BOT_MODAL_COLOR_STEP: f32 = 18.0 + 34.0;
pub(super) const BOT_MODAL_CLIENT_STEP: f32 = 18.0 + 38.0;
pub(super) const BOT_MODAL_PROMPT_LABEL_STEP: f32 = 18.0;
pub(super) const BOT_MODAL_PROMPT_GAP: f32 = 10.0;
pub(super) const BOT_MODAL_DIR_STEP: f32 = 34.0;
pub(super) const BOT_MODAL_MEMORY_STEP: f32 = 36.0;
pub(super) const BOT_MODAL_ACTIONS_H: f32 = 28.0;

pub(super) fn bot_modal_prompt_line_height(fonts: ShellFonts) -> f32 {
    (fonts.ui_line_height - 1.0).max(17.0)
}

pub(super) fn bot_modal_prompt_height(fonts: ShellFonts) -> f32 {
    (BOT_MODAL_PROMPT_LINES as f32 * bot_modal_prompt_line_height(fonts) + 12.0).ceil()
}

pub(super) fn bot_modal_height(prompt_h: f32) -> f32 {
    BOT_MODAL_TOP_PAD
        + BOT_MODAL_HEADER_STEP
        + BOT_MODAL_NAME_STEP
        + BOT_MODAL_AVATAR_STEP
        + BOT_MODAL_COLOR_STEP
        + BOT_MODAL_CLIENT_STEP
        + BOT_MODAL_PROMPT_LABEL_STEP
        + prompt_h
        + BOT_MODAL_PROMPT_GAP
        + BOT_MODAL_DIR_STEP
        + BOT_MODAL_MEMORY_STEP
        + BOT_MODAL_ACTIONS_H
        + BOT_MODAL_BOTTOM_PAD
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_text_field_boxed_multiline(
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

    let font_size = fonts.ui_small;
    let line_h = bot_modal_prompt_line_height(fonts);
    let inner = Rect::new(
        rect.x + 7.0,
        rect.y + 6.0,
        (rect.w - 14.0).max(20.0),
        (rect.h - 12.0).max(line_h),
    );
    let inner_clip = inner.intersect(clip);
    let max_rows = (inner.h / line_h).floor().max(1.0) as usize;
    let text = field.text();
    let baseline_offset = (line_h - 4.0).max(font_size);

    if text.is_empty() {
        if let Some(ime) = preedit {
            let cx = frame.text(
                Font::ui(font_size),
                (inner.x, inner.y + baseline_offset),
                ime,
                p.accent,
                inner_clip,
            );
            if focused {
                let caret = Rect::new(cx, inner.y + 2.0, 1.5, (line_h - 4.0).max(8.0));
                frame.rect_clipped(caret, 0.0, p.accent, rect);
                return Some(caret);
            }
            return None;
        }
        let ph_lines = wrap_lines(frame, placeholder, font_size, inner.w);
        for (idx, line) in ph_lines.iter().take(max_rows).enumerate() {
            let ty = inner.y + idx as f32 * line_h;
            frame.text(
                Font::ui(font_size),
                (inner.x, ty + baseline_offset),
                line,
                p.text_dim,
                inner_clip,
            );
        }
        if focused {
            let caret = Rect::new(inner.x, inner.y + 2.0, 1.5, (line_h - 4.0).max(8.0));
            frame.rect_clipped(caret, 0.0, p.accent, rect);
            return Some(caret);
        }
        return None;
    }

    struct WrappedSpan<'a> {
        text: &'a str,
        start: usize,
        end: usize,
    }

    let mut spans: Vec<WrappedSpan<'_>> = Vec::new();
    let mut para_start = 0usize;
    for raw in text.split('\n') {
        if raw.is_empty() {
            spans.push(WrappedSpan {
                text: "",
                start: para_start,
                end: para_start,
            });
        } else {
            let mut seg_start = 0usize;
            for (ci, ch) in raw.char_indices() {
                let next_end = ci + ch.len_utf8();
                if ci > seg_start
                    && frame.measure(Font::ui(font_size), &raw[seg_start..next_end]) > inner.w
                {
                    spans.push(WrappedSpan {
                        text: &raw[seg_start..ci],
                        start: para_start + seg_start,
                        end: para_start + ci,
                    });
                    seg_start = ci;
                }
            }
            spans.push(WrappedSpan {
                text: &raw[seg_start..],
                start: para_start + seg_start,
                end: para_start + raw.len(),
            });
        }
        para_start += raw.len() + 1;
    }

    let caret_pos = field.caret().min(text.len());
    let mut caret_row = spans.len().saturating_sub(1);
    for (idx, span) in spans.iter().enumerate() {
        if caret_pos >= span.start && caret_pos <= span.end {
            caret_row = idx;
        }
    }
    let first_row = if focused {
        caret_row.saturating_sub(max_rows.saturating_sub(1))
    } else {
        0
    };

    let mut caret_rect = None;
    for (visible_idx, (row_idx, span)) in spans
        .iter()
        .enumerate()
        .skip(first_row)
        .take(max_rows)
        .enumerate()
    {
        let ty = inner.y + visible_idx as f32 * line_h;
        if focused && row_idx == caret_row {
            let split = (caret_pos.saturating_sub(span.start)).min(span.text.len());
            let (before, after) = span.text.split_at(split);
            let mut cx = inner.x;
            if !before.is_empty() {
                cx = frame.text(
                    Font::ui(font_size),
                    (cx, ty + baseline_offset),
                    before,
                    p.text,
                    inner_clip,
                );
            }
            if let Some(ime) = preedit {
                cx = frame.text(
                    Font::ui(font_size),
                    (cx, ty + baseline_offset),
                    ime,
                    p.accent,
                    inner_clip,
                );
            }
            let c = Rect::new(cx, ty + 2.0, 1.5, (line_h - 4.0).max(8.0));
            frame.rect_clipped(c, 0.0, p.accent, rect);
            caret_rect = Some(c);
            if !after.is_empty() {
                let _ = frame.text(
                    Font::ui(font_size),
                    (cx, ty + baseline_offset),
                    after,
                    p.text,
                    inner_clip,
                );
            }
        } else if !span.text.is_empty() {
            let _ = frame.text(
                Font::ui(font_size),
                (inner.x, ty + baseline_offset),
                span.text,
                p.text,
                inner_clip,
            );
        }
    }
    caret_rect
}

pub(super) fn draw_bot_sync_modal(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    modal: &BotSyncModalState<'_>,
    out: &mut DrawOutput,
) {
    let bounds = state.layout.bounds;
    frame.rect_clipped(bounds, 0.0, Color::hex(0x000000).alpha(0.45), bounds);
    out.hits.push(HitRegion {
        rect: bounds,
        target: HitTarget::BotSyncCancel,
    });
    let w = 540.0_f32.min((bounds.w - 24.0).max(260.0));
    let h = 420.0_f32.min((bounds.h - 24.0).max(280.0));
    let card = Rect::new(
        bounds.x + (bounds.w - w) * 0.5,
        bounds.y + (bounds.h - h) * 0.5,
        w,
        h,
    );
    draw_surface(frame, card, p.editor_bg, p.border, RADIUS_ISLAND, bounds);
    out.hits.push(HitRegion {
        rect: card,
        target: HitTarget::ClosePopovers,
    });
    let x = card.x + 18.0;
    let y = card.y + 18.0;
    frame.text(
        Font::ui(fonts.ui + 1.0).bold(),
        (x, y + 16.0),
        t!("ade-sync-modal-title"),
        p.text,
        card,
    );
    let tab = Rect::new(card.right() - 130., y, 110., 24.);
    frame.text(
        Font::ui(fonts.ui_small),
        (tab.x, y + 16.),
        if modal.buttons.is_empty() {
            t!("ade-sync-tab-maintenance")
        } else {
            t!("ade-sync-tab-settings")
        },
        p.text,
        card,
    );
    out.hits.push(HitRegion {
        rect: tab,
        target: HitTarget::Maintenance(99),
    });
    if !modal.buttons.is_empty() {
        let col = (w - 36.) / 3.;
        let step = (h - 108.) / 9.;
        for (i, label) in modal.buttons.iter().enumerate() {
            let rect = if i < 13 {
                Rect::new(
                    x + (i % 3) as f32 * col,
                    y + 32. + (i / 3) as f32 * step,
                    col - 4.,
                    step - 4.,
                )
            } else {
                Rect::new(x, y + 32. + (i - 8) as f32 * step, w - 36., step)
            };
            if i < 13 {
                draw_surface(frame, rect, p.editor_bg, p.border, 5., card);
                out.hits.push(HitRegion {
                    rect,
                    target: HitTarget::Maintenance(i),
                })
            }
            frame.text(
                Font::ui(fonts.ui_small),
                (rect.x + 4., fonts.ui_baseline(rect, fonts.ui_small)),
                label,
                p.text,
                rect,
            );
        }
        for (offset, label, target) in [
            (0., t!("ade-common-close"), HitTarget::BotSyncCancel),
            (140., t!("ade-sync-save-and-sync"), HitTarget::BotSyncSave),
        ] {
            let rect = Rect::new(x + offset, card.bottom() - 44., 120., 30.);
            draw_surface(frame, rect, p.editor_bg, p.border, 5., card);
            frame.text(
                Font::ui(fonts.ui_small),
                (rect.x + 8., fonts.ui_baseline(rect, fonts.ui_small)),
                label,
                p.text,
                card,
            );
            out.hits.push(HitRegion { rect, target });
        }
        return;
    }
    frame.text(
        Font::ui(fonts.ui_small),
        (x, y + 48.0),
        t!("ade-sync-repo-label"),
        p.text_muted,
        card,
    );
    let input = Rect::new(x, y + 58.0, w - 36.0, 32.0);
    let focused = state.focus == FocusTarget::BotSyncUrl;
    let caret = draw_text_field_single(
        frame,
        p,
        fonts,
        input,
        modal.url,
        "https://... / git@... / file://...",
        focused,
        if focused { state.ime_preedit } else { None },
        card,
    );
    if focused {
        out.ime_cursor = caret;
    }
    out.hits.push(HitRegion {
        rect: input,
        target: HitTarget::BotSyncUrlInput,
    });
    frame.text(
        Font::ui(fonts.ui_small),
        (x, y + 116.0),
        t!("ade-sync-local-dir"),
        p.text_muted,
        card,
    );
    let root = modal
        .root
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| {
            t!(
                "ade-sync-default-dir",
                dir = winc_ade_runtime::resolve_bots_root(None)
                    .display()
                    .to_string(),
            )
        });
    frame.text(
        Font::ui(fonts.ui_small),
        (x, y + 141.0),
        &root,
        p.text,
        Rect::new(x, y + 122.0, (w - 200.0).max(60.0), 27.0),
    );
    let auto = if modal.auto_sync {
        t!("ade-sync-auto-checked")
    } else {
        t!("ade-sync-auto-unchecked")
    };
    let toggle = Rect::new(x, y + 169.0, w - 36.0, 28.0);
    frame.text(
        Font::ui(fonts.ui_small),
        (x, y + 188.0),
        auto,
        p.text,
        toggle,
    );
    out.hits.push(HitRegion {
        rect: toggle,
        target: HitTarget::BotSyncToggleAuto,
    });
    // Saved-configuration status block; the draft fields above only apply after saving.
    for (i, (label, value)) in [
        (t!("ade-sync-row-policy"), modal.policy.as_str()),
        (t!("ade-sync-row-phase"), modal.phase.as_str()),
        (t!("ade-sync-row-last"), modal.last_success.as_str()),
    ]
    .into_iter()
    .enumerate()
    {
        let line = format!("{label}{value}");
        frame.text(
            Font::ui(fonts.ui_small),
            (x, y + 218.0 + i as f32 * 18.0),
            &line,
            p.text,
            card,
        );
    }
    let status = modal.status.unwrap_or("");
    // Wrap diagnostics so long Git messages remain readable inside the card.
    for (i, text) in wrap_lines(frame, status, fonts.ui_small, (w - 36.0).max(1.0))
        .iter()
        .take(3)
        .enumerate()
    {
        frame.text(
            Font::ui(fonts.ui_small),
            (x, y + 278.0 + i as f32 * 16.0),
            text,
            p.text_muted,
            card,
        );
    }
    for (rect, label, target, enabled) in [
        (
            Rect::new(card.right() - 170.0, y + 123.0, 90.0, 28.0),
            t!("ade-sync-choose-dir"),
            HitTarget::BotSyncPickFolder,
            !modal.in_flight,
        ),
        (
            Rect::new(card.right() - 72.0, y + 123.0, 54.0, 28.0),
            t!("ade-common-default"),
            HitTarget::BotSyncUseDefaultFolder,
            !modal.in_flight,
        ),
        (
            Rect::new(x, card.bottom() - 48.0, 112.0, 30.0),
            modal.refresh_label,
            HitTarget::RefreshBotsFromRoot,
            !modal.in_flight,
        ),
        (
            Rect::new(card.right() - 202.0, card.bottom() - 48.0, 70.0, 30.0),
            t!("ade-common-close"),
            HitTarget::BotSyncCancel,
            true,
        ),
        (
            Rect::new(card.right() - 124.0, card.bottom() - 48.0, 106.0, 30.0),
            t!("ade-sync-save-and-sync"),
            HitTarget::BotSyncSave,
            !modal.in_flight,
        ),
    ] {
        draw_surface(frame, rect, p.editor_bg, p.border, 5.0, card);
        frame.text(
            Font::ui(fonts.ui_small),
            (rect.x + 8.0, fonts.ui_baseline(rect, fonts.ui_small)),
            label,
            if enabled { p.text } else { p.text_muted },
            card,
        );
        if enabled {
            out.hits.push(HitRegion { rect, target });
        }
    }
}

pub(super) fn draw_bot_modal(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    modal: &BotModalState<'_>,
    out: &mut DrawOutput,
) {
    let bounds = state.layout.bounds;
    // 半透明遮罩拦截背景点击
    frame.rect_clipped(bounds, 0.0, Color::hex(0x000000).alpha(0.45), bounds);
    out.hits.push(HitRegion {
        rect: bounds,
        target: HitTarget::CloseBotModal,
    });

    let prompt_h = bot_modal_prompt_height(fonts);
    let mw = 420.0_f32.min((bounds.w - 32.0).max(260.0));
    let mh = bot_modal_height(prompt_h).min((bounds.h - 24.0).max(240.0));
    let card = Rect::new(
        bounds.x + (bounds.w - mw) * 0.5,
        bounds.y + (bounds.h - mh) * 0.5,
        mw,
        mh,
    );
    draw_surface(frame, card, p.editor_bg, p.border, RADIUS_ISLAND, bounds);
    // 防止点击卡片空白处穿透关闭弹窗
    out.hits.push(HitRegion {
        rect: card,
        target: HitTarget::ClosePopovers,
    });

    let pad = 18.0;
    let iw = card.w - pad * 2.0;
    let mut y = card.y + BOT_MODAL_TOP_PAD;

    let hdr = Rect::new(card.x + pad, y, iw, 24.0);
    frame.text(
        Font::ui(fonts.ui + 1.0).bold(),
        (hdr.x, fonts.ui_baseline(hdr, fonts.ui + 1.0)),
        if modal.editing {
            t!("ade-bot-modal-title-edit")
        } else {
            t!("ade-bot-modal-title-new")
        },
        p.text,
        card,
    );
    let close_r = Rect::new(hdr.right() - 22.0, hdr.y + 2.0, 20.0, 20.0);
    draw_tiny_icon(frame, p, close_r, state.hover, card, |f, c, col, cl| {
        icons::close(f, c, 8.0, col, cl);
    });
    out.hits.push(HitRegion {
        rect: close_r,
        target: HitTarget::CloseBotModal,
    });
    y += 32.0;

    // 头像实时预览 + 名称输入框
    let preview_name = if modal.name.text().trim().is_empty() {
        t!("ade-bot-default-name")
    } else {
        modal.name.text().trim()
    };
    let active_color_slot = modal
        .color
        .map(usize::from)
        .unwrap_or_else(|| badge_slot_hash(preview_name, p.badges.len()))
        % p.badges.len();
    let preview_r = Rect::new(card.x + pad, y + 2.0, 44.0, 44.0);
    draw_bot_avatar(
        frame,
        p,
        fonts,
        preview_name,
        modal.avatar,
        Some(active_color_slot as u8),
        preview_r,
        10.0,
        fonts.ui + 4.0,
        card,
    );
    let name_x = preview_r.right() + 12.0;
    let name_w = (iw - 56.0).max(80.0);
    frame.text(
        Font::ui(fonts.ui_small),
        (name_x, y + 11.0),
        t!("ade-bot-modal-name-label"),
        p.text_muted,
        card,
    );
    let name_r = Rect::new(name_x, y + 18.0, name_w, 30.0);
    let name_focused = state.focus == FocusTarget::BotName;
    let caret = draw_text_field_single(
        frame,
        p,
        fonts,
        name_r,
        modal.name,
        t!("ade-bot-modal-name-placeholder"),
        name_focused,
        if name_focused {
            state.ime_preedit
        } else {
            None
        },
        card,
    );
    if name_focused {
        out.ime_cursor = caret;
    }
    out.hits.push(HitRegion {
        rect: name_r,
        target: HitTarget::FocusBotName,
    });
    y += 58.0;

    // 头像选择（首字 + 10 个内置单色矢量预设）
    frame.text(
        Font::ui(fonts.ui_small),
        (card.x + pad, y + 11.0),
        t!("ade-bot-modal-avatar"),
        p.text_muted,
        card,
    );
    y += 18.0;
    let av_count = 1 + crate::avatars::BOT_AVATARS.len();
    let av_gap = 5.0;
    let av_w = (iw - av_gap * (av_count - 1) as f32) / av_count as f32;
    let av_h = 28.0;
    for i in 0..av_count {
        let r = Rect::new(card.x + pad + i as f32 * (av_w + av_gap), y, av_w, av_h);
        let target_key: Option<&'static str> = if i == 0 {
            None
        } else {
            Some(crate::avatars::BOT_AVATARS[i - 1].key)
        };
        let active = modal.avatar == target_key;
        let hovered = r.contains(state.hover.0, state.hover.1);
        let bg = if active {
            p.selected_inactive
        } else if hovered {
            p.hover
        } else {
            p.group_bg
        };
        let edge = if active {
            p.accent.alpha(0.85)
        } else {
            p.border.alpha(0.45)
        };
        draw_surface(frame, r, bg, edge, RADIUS_ROW, card);
        let fg = if active { p.text } else { p.text_muted };
        if let Some(key) = target_key {
            let preset = &crate::avatars::BOT_AVATARS[i - 1];
            draw_mono_svg_icon(
                frame,
                key,
                preset.svg,
                (r.x + r.w * 0.5, r.y + r.h * 0.5),
                16.0,
                fg,
                r,
            );
        } else {
            let glyph = monogram(preview_name);
            let gw = frame.measure(Font::ui(fonts.ui).bold(), &glyph);
            frame.text(
                Font::ui(fonts.ui).bold(),
                (r.x + (r.w - gw) * 0.5, fonts.ui_baseline(r, fonts.ui)),
                &glyph,
                fg,
                r,
            );
        }
        out.hits.push(HitRegion {
            rect: r,
            target: HitTarget::PickBotAvatar(target_key.map(str::to_owned)),
        });
    }
    y += 38.0;

    // 背景色选择（复用主题 10 色徽章调色板）
    frame.text(
        Font::ui(fonts.ui_small),
        (card.x + pad, y + 11.0),
        t!("ade-bot-modal-color"),
        p.text_muted,
        card,
    );
    y += 18.0;
    let sw_size = 24.0;
    let sw_gap = ((iw - sw_size * p.badges.len() as f32)
        / (p.badges.len().saturating_sub(1) as f32))
        .clamp(4.0, 14.0);
    for (i, &(sbg, sfg)) in p.badges.iter().enumerate() {
        let r = Rect::new(
            card.x + pad + i as f32 * (sw_size + sw_gap),
            y,
            sw_size,
            sw_size,
        );
        let active = active_color_slot == i;
        let hovered = r.contains(state.hover.0, state.hover.1);
        if active || hovered {
            let ring_col = if active { p.text } else { p.border };
            frame.rect_clipped(r, sw_size * 0.5, ring_col, card);
            let inner = r.inset(2.0, 2.0);
            frame.rect_clipped(inner, inner.h * 0.5, sbg, card);
        } else {
            frame.rect_clipped(r, sw_size * 0.5, sbg, card);
        }
        if active {
            let (cx, cy) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
            let mark = [
                Stroke::Line(cx - 4.0, cy + 0.3, cx - 1.2, cy + 3.2),
                Stroke::Line(cx - 1.2, cy + 3.2, cx + 4.3, cy - 2.8),
            ];
            frame.stroke(&mark, 1.8, sfg, r);
        }
        out.hits.push(HitRegion {
            rect: r,
            target: HitTarget::PickBotColor(Some(i as u8)),
        });
    }
    y += 34.0;

    // 默认客户端选择
    frame.text(
        Font::ui(fonts.ui_small),
        (card.x + pad, y + 11.0),
        t!("ade-bot-modal-backend"),
        p.text_muted,
        card,
    );
    y += 18.0;
    let clients = state.client_order;
    let gap = 6.0;
    let pill_w = (iw - gap * 3.0) / 4.0;
    for (i, backend) in clients.into_iter().enumerate() {
        let r = Rect::new(card.x + pad + i as f32 * (pill_w + gap), y, pill_w, 28.0);
        let active = modal.backend == backend;
        let hovered = r.contains(state.hover.0, state.hover.1);
        let bg = if active {
            p.selected_inactive
        } else if hovered {
            p.hover
        } else {
            p.group_bg
        };
        let edge = if active {
            p.accent.alpha(0.75)
        } else {
            p.border.alpha(0.45)
        };
        draw_surface(frame, r, bg, edge, RADIUS_ROW, card);
        draw_client_icon(
            frame,
            backend.key(),
            (r.x + 14.0, r.y + r.h * 0.5),
            12.0,
            if active { p.text } else { p.text_muted },
            r,
        );
        let short_name = if backend == Backend::Antigravity {
            "Agy"
        } else {
            backend.name()
        };
        let lbl = ellipsize(frame, short_name, fonts.ui_small, (r.w - 28.0).max(16.0));
        frame.text(
            Font::ui(fonts.ui_small),
            (r.x + 24.0, fonts.ui_baseline(r, fonts.ui_small)),
            &lbl,
            if active { p.text } else { p.text_muted },
            r,
        );
        out.hits.push(HitRegion {
            rect: r,
            target: HitTarget::PickBotBackend(backend),
        });
    }
    y += 38.0;

    // 系统提示词（3 行多行输入）
    frame.text(
        Font::ui(fonts.ui_small),
        (card.x + pad, y + 11.0),
        t!("ade-bot-modal-prompt-label"),
        p.text_muted,
        card,
    );
    y += BOT_MODAL_PROMPT_LABEL_STEP;
    let prompt_r = Rect::new(card.x + pad, y, iw, prompt_h);
    let prompt_focused = state.focus == FocusTarget::BotPrompt;
    let p_caret = draw_text_field_boxed_multiline(
        frame,
        p,
        fonts,
        prompt_r,
        modal.prompt,
        t!("ade-bot-modal-prompt-placeholder"),
        prompt_focused,
        if prompt_focused {
            state.ime_preedit
        } else {
            None
        },
        card,
    );
    if prompt_focused {
        out.ime_cursor = p_caret;
    }
    out.hits.push(HitRegion {
        rect: prompt_r,
        target: HitTarget::FocusBotPrompt,
    });
    y += prompt_h + BOT_MODAL_PROMPT_GAP;

    let dir_label = modal.workspace_dir.map_or_else(
        || t!("ade-bot-modal-repo-default").to_owned(),
        |path| t!("ade-bot-modal-repo-bound", path = path.display().to_string()),
    );
    let mut dir_r = Rect::new(card.x + pad, y, iw, 26.0);
    if modal.workspace_dir.is_some() {
        let clear = Rect::new(dir_r.right() - 60.0, y, 60.0, dir_r.h);
        dir_r.w -= 66.0;
        draw_pill_button(
            frame,
            p,
            fonts,
            clear,
            t!("ade-bot-modal-unbind"),
            false,
            state.hover,
            card,
        );
        push_hit(out, clear, card, HitTarget::ClearBotFolder);
    }
    draw_surface(
        frame,
        dir_r,
        if dir_r.contains(state.hover.0, state.hover.1) {
            p.hover
        } else {
            p.group_bg
        },
        p.border.alpha(0.35),
        RADIUS_ROW,
        card,
    );
    let dir_txt = ellipsize(
        frame,
        &dir_label,
        fonts.ui_small,
        (dir_r.w - 16.0).max(20.0),
    );
    frame.text(
        Font::ui(fonts.ui_small),
        (dir_r.x + 8.0, fonts.ui_baseline(dir_r, fonts.ui_small)),
        &dir_txt,
        p.text_muted,
        dir_r,
    );
    out.hits.push(HitRegion {
        rect: dir_r,
        target: HitTarget::PickBotFolder,
    });
    y += 34.0;

    // Bot 独立记忆开关（MEMORY.md / memory/*.md）
    let mem_r = Rect::new(card.x + pad, y, iw, 26.0);
    let mem_hovered = mem_r.contains(state.hover.0, state.hover.1);
    draw_surface(
        frame,
        mem_r,
        if mem_hovered { p.hover } else { p.group_bg },
        if modal.memory_enabled {
            p.accent.alpha(0.55)
        } else {
            p.border.alpha(0.35)
        },
        RADIUS_ROW,
        card,
    );
    let box_r = Rect::new(mem_r.x + 8.0, mem_r.y + 6.0, 14.0, 14.0);
    draw_surface(
        frame,
        box_r,
        if modal.memory_enabled {
            p.accent
        } else {
            p.editor_bg
        },
        if modal.memory_enabled {
            p.accent
        } else {
            p.border
        },
        3.0,
        mem_r,
    );
    if modal.memory_enabled {
        let (bx, by) = (box_r.x, box_r.y);
        let mark = [
            cpui_render::Stroke::Line(bx + 3.2, by + 7.2, bx + 5.9, by + 10.0),
            cpui_render::Stroke::Line(bx + 5.9, by + 10.0, bx + 10.8, by + 4.3),
        ];
        frame.stroke(&mark, 1.5, p.editor_bg, mem_r);
    }
    frame.text(
        Font::ui(fonts.ui_small),
        (
            box_r.right() + 8.0,
            fonts.ui_baseline(mem_r, fonts.ui_small),
        ),
        t!("ade-bot-modal-memory"),
        if modal.memory_enabled {
            p.text
        } else {
            p.text_muted
        },
        mem_r,
    );
    out.hits.push(HitRegion {
        rect: mem_r,
        target: HitTarget::ToggleBotMemory,
    });
    y += 36.0;

    // 底部按钮
    let btn_w = 78.0;
    let ok_r = Rect::new(card.right() - pad - btn_w, y, btn_w, 28.0);
    let cancel_r = Rect::new(ok_r.x - 8.0 - btn_w, y, btn_w, 28.0);
    draw_pill_button(
        frame,
        p,
        fonts,
        cancel_r,
        t!("ade-common-cancel"),
        false,
        state.hover,
        card,
    );
    draw_pill_button(
        frame,
        p,
        fonts,
        ok_r,
        if modal.editing {
            t!("ade-common-save")
        } else {
            t!("ade-common-create")
        },
        true,
        state.hover,
        card,
    );
    out.hits.push(HitRegion {
        rect: cancel_r,
        target: HitTarget::CloseBotModal,
    });
    out.hits.push(HitRegion {
        rect: ok_r,
        target: HitTarget::ConfirmCreateBot,
    });
}

// Drawing helpers receive explicit geometry and interaction state.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_bot_context_menu(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    menu: &BotMenuState<'_>,
    out: &mut DrawOutput,
) {
    let Some(bot) = state.bots.iter().find(|b| b.id == menu.bot_id) else {
        return;
    };
    let bounds = state.layout.bounds;
    let nav = state.layout.nav;
    let mw = 156.0_f32.min((nav.w - 12.0).max(120.0));
    let row_h = 28.0;
    let sep_h = 9.0;
    let mh = row_h * 7.0 + sep_h + 8.0;
    let max_x = (nav.right() - mw - 6.0).max(nav.x + 4.0);
    let mx = menu.pos.0.clamp(nav.x + 4.0, max_x);
    let my = menu
        .pos
        .1
        .clamp(nav.y + 4.0, (bounds.bottom() - mh - 28.0).max(nav.y + 4.0));
    let card = Rect::new(mx, my, mw, mh);

    // 空白处点击关闭菜单
    out.hits.push(HitRegion {
        rect: bounds,
        target: HitTarget::CloseBotMenu,
    });
    draw_surface(frame, card, p.editor_bg, p.border, RADIUS_TAB, bounds);

    let mut y = card.y + 4.0;
    let items: Vec<(String, HitTarget, bool)> = {
        let mut v = Vec::new();
        v.push((
            t!("ade-bot-menu-open-chat").to_owned(),
            HitTarget::OpenBot(bot.id.clone()),
            false,
        ));
        v.push((
            t!("ade-bot-menu-open-panel").to_owned(),
            HitTarget::OpenBotPanel(bot.id.clone()),
            false,
        ));
        v.push((
            t!("ade-bot-menu-new-session").to_owned(),
            HitTarget::AddBotSession(bot.id.clone()),
            false,
        ));
        v.push((
            t!("ade-bot-menu-edit").to_owned(),
            HitTarget::EditBot(bot.id.clone()),
            false,
        ));
        v.push((
            t!("ade-bot-menu-open-folder").to_owned(),
            HitTarget::OpenBotFolder(bot.id.clone()),
            false,
        ));
        v.push((
            if bot.collapsed {
                t!("ade-bot-menu-expand-sessions").to_owned()
            } else {
                t!("ade-bot-menu-collapse-sessions").to_owned()
            },
            HitTarget::ToggleBot(bot.id.clone()),
            false,
        ));
        v
    };
    for (label, target, danger) in items {
        let r = Rect::new(card.x + 4.0, y, card.w - 8.0, row_h);
        let hovered = r.contains(state.hover.0, state.hover.1);
        if hovered {
            frame.rect_clipped(r, RADIUS_ROW, p.hover, card);
        }
        let col = if danger { p.error } else { p.text };
        frame.text(
            Font::ui(fonts.ui_small),
            (r.x + 10.0, fonts.ui_baseline(r, fonts.ui_small)),
            &label,
            col,
            r,
        );
        out.hits.push(HitRegion { rect: r, target });
        y += row_h;
    }

    // 分隔线
    frame.rect_clipped(
        Rect::new(card.x + 8.0, y + 4.0, (card.w - 16.0).max(0.0), 1.0),
        0.0,
        p.border.alpha(0.45),
        card,
    );
    y += sep_h;

    let del_r = Rect::new(card.x + 4.0, y, card.w - 8.0, row_h);
    if del_r.contains(state.hover.0, state.hover.1) {
        frame.rect_clipped(del_r, RADIUS_ROW, p.hover, card);
    }
    frame.text(
        Font::ui(fonts.ui_small),
        (del_r.x + 10.0, fonts.ui_baseline(del_r, fonts.ui_small)),
        t!("ade-bot-menu-delete"),
        p.error,
        del_r,
    );
    out.hits.push(HitRegion {
        rect: del_r,
        target: HitTarget::DeleteBot(bot.id.clone()),
    });
}

pub(super) fn quota_tint(p: &Palette, remaining_pct: Option<f64>) -> Color {
    match remaining_pct {
        Some(pct) if pct < 20.0 => p.error,
        Some(pct) if pct < 50.0 => p.warning,
        Some(_) => p.text_muted,
        None => p.text_dim,
    }
}

pub(super) fn compact_quota_label(
    snap: &winc_ade_runtime::AgentQuotaSnapshot,
    now: u64,
) -> (String, Option<f64>) {
    // 按模型组分组（保留插入顺序），避免多分组后端因单个已耗尽组误显 0%。
    let mut groups: Vec<(&str, Vec<&winc_ade_runtime::QuotaBucket>)> = Vec::new();
    for bucket in &snap.buckets {
        if let Some((_, list)) = groups.iter_mut().find(|(g, _)| *g == bucket.group.as_str()) {
            list.push(bucket);
        } else {
            groups.push((bucket.group.as_str(), vec![bucket]));
        }
    }

    let cmp_bucket = |a: &&winc_ade_runtime::QuotaBucket, b: &&winc_ade_runtime::QuotaBucket| {
        a.remaining_pct
            .partial_cmp(&b.remaining_pct)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.window_minutes.cmp(&b.window_minutes))
    };

    let mut available_bottlenecks: Vec<&winc_ade_runtime::QuotaBucket> = Vec::new();
    let mut earliest_exhausted_reset: Option<u64> = None;

    for (_, buckets) in groups {
        // 已耗尽窗口：remaining_pct <= 0 且重置时间在未来；组恢复时间取最晚。
        let exhausted_reset = buckets
            .iter()
            .filter(|b| b.remaining_pct <= 0.0)
            .filter_map(|b| b.resets_at.filter(|&ts| ts > now))
            .max();
        if let Some(group_reset) = exhausted_reset {
            earliest_exhausted_reset =
                Some(earliest_exhausted_reset.map_or(group_reset, |cur| cur.min(group_reset)));
            continue;
        }

        // 排除“已过期且为 0%”的窗口；若全部被排除则视为可用但无活跃限制。
        // 底部徽章优先展示 5h 额度（window_minutes == 300），不存在时回落到最短窗口。
        let active_buckets: Vec<&winc_ade_runtime::QuotaBucket> = buckets
            .iter()
            .copied()
            .filter(|b| !(b.remaining_pct <= 0.0 && b.resets_at.is_some_and(|ts| ts <= now)))
            .collect();
        let active_best = active_buckets
            .iter()
            .copied()
            .find(|b| b.window_minutes == 300)
            .or_else(|| {
                active_buckets.into_iter().min_by(|a, b| {
                    a.window_minutes.cmp(&b.window_minutes).then_with(|| {
                        a.remaining_pct
                            .partial_cmp(&b.remaining_pct)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                })
            });
        if let Some(bucket) = active_best {
            available_bottlenecks.push(bucket);
        }
    }

    if let Some(bucket) = available_bottlenecks.into_iter().min_by(cmp_bucket) {
        let mut text = format!("{:.0}%", bucket.remaining_pct);
        if let Some(reset) = bucket.resets_at {
            text.push(' ');
            text.push_str(&winc_ade_runtime::format_countdown(reset, now));
        }
        return (text, Some(bucket.remaining_pct));
    }

    if let Some(reset) = earliest_exhausted_reset {
        let text = format!("0% {}", winc_ade_runtime::format_countdown(reset, now));
        return (text, Some(0.0));
    }

    if snap.error.is_some() {
        ("!".to_owned(), None)
    } else {
        (t!("ade-quota-connected").to_owned(), None)
    }
}

/// 在所有原生挂载面板之上绘制底部 CLI Agent 额度详情浮窗（含进度条与重置倒计时）。
#[allow(clippy::too_many_arguments)] // Explicit geometry and live quota state.
pub fn draw_quota_popover_overlay(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    bounds: Rect,
    anchor: Option<Rect>,
    hover: (f32, f32),
    quotas: &[winc_ade_runtime::AgentQuotaSnapshot],
    refreshing: bool,
    now: u64,
) -> Vec<HitRegion> {
    let mut hits = Vec::new();
    // 空白处点击关闭浮窗
    hits.push(HitRegion {
        rect: bounds,
        target: HitTarget::CloseQuotaPopover,
    });

    let pad = 12.0;
    let card_w = 340.0_f32.min((bounds.w - 24.0).max(240.0));
    let header_h = 30.0;
    let mut body_h = 8.0;
    for snap in quotas {
        body_h += 24.0; // Agent title row
        if snap.buckets.is_empty() {
            body_h += 22.0;
        } else {
            body_h += snap.buckets.len() as f32 * 34.0;
        }
        body_h += 10.0;
    }
    if quotas.is_empty() {
        body_h += 28.0;
    }
    let card_h = (header_h + body_h + pad * 0.5).min((bounds.h - 48.0).max(120.0));
    let anchor_x = anchor.map_or(bounds.x + 12.0, |r| r.x);
    let anchor_y = anchor.map_or(bounds.bottom() - winc_theme::STATUS_HEIGHT - 6.0, |r| {
        r.y - 6.0
    });
    let x = anchor_x.clamp(
        bounds.x + 8.0,
        (bounds.right() - card_w - 8.0).max(bounds.x + 8.0),
    );
    let y = (anchor_y - card_h).clamp(
        bounds.y + 8.0,
        (bounds.bottom() - card_h - 8.0).max(bounds.y + 8.0),
    );
    let card = Rect::new(x, y, card_w, card_h);

    // 柔和阴影 + 卡片底色
    frame.rect_clipped(
        Rect::new(card.x + 1.0, card.y + 3.0, card.w, card.h),
        RADIUS_ISLAND,
        Color::hex(0x000000).alpha(0.18),
        bounds,
    );
    draw_surface(frame, card, p.editor_bg, p.border, RADIUS_ISLAND, bounds);

    // 拦截卡片内部空白点击，避免误关闭
    hits.push(HitRegion {
        rect: card,
        target: HitTarget::ConsumeOverlay,
    });

    // 顶部标题与刷新按钮
    let hdr = Rect::new(card.x + pad, card.y + 4.0, card.w - pad * 2.0, header_h);
    frame.text(
        Font::ui(fonts.ui),
        (hdr.x, fonts.ui_baseline(hdr, fonts.ui)),
        t!("ade-quota-modal-title"),
        p.text,
        hdr,
    );
    let refresh_label = if refreshing {
        t!("ade-common-refreshing")
    } else {
        t!("ade-common-refresh")
    };
    let rw = frame.measure(Font::ui(fonts.ui_small), refresh_label) + 16.0;
    let refresh_r = Rect::new(hdr.right() - rw, hdr.y + 5.0, rw, 20.0);
    draw_pill_button(
        frame,
        p,
        fonts,
        refresh_r,
        refresh_label,
        false,
        hover,
        card,
    );
    if !refreshing {
        hits.push(HitRegion {
            rect: refresh_r,
            target: HitTarget::RefreshAgentQuotas,
        });
    }

    let mut cy = hdr.bottom() + 2.0;
    frame.rect_clipped(
        Rect::new(card.x + pad, cy, card.w - pad * 2.0, 1.0),
        0.0,
        p.border.alpha(0.45),
        card,
    );
    cy += 8.0;

    if quotas.is_empty() {
        let r = Rect::new(card.x + pad, cy, card.w - pad * 2.0, 24.0);
        frame.text(
            Font::ui(fonts.ui_small),
            (r.x, fonts.ui_baseline(r, fonts.ui_small)),
            t!("ade-quota-empty"),
            p.text_dim,
            r,
        );
        return hits;
    }

    let inner_w = card.w - pad * 2.0;
    for (idx, snap) in quotas.iter().enumerate() {
        if idx > 0 {
            frame.rect_clipped(
                Rect::new(card.x + pad, cy - 4.0, inner_w, 1.0),
                0.0,
                p.border.alpha(0.3),
                card,
            );
            cy += 4.0;
        }
        let title_r = Rect::new(card.x + pad, cy, inner_w, 20.0);
        draw_client_icon(
            frame,
            snap.backend.key(),
            (title_r.x + 7.0, title_r.y + title_r.h * 0.5),
            13.0,
            p.text,
            card,
        );
        let name = snap.backend.name();
        frame.text(
            Font::ui(fonts.ui_small),
            (title_r.x + 20.0, fonts.ui_baseline(title_r, fonts.ui_small)),
            name,
            p.text,
            title_r,
        );
        if let Some(tier) = snap.tier.as_deref() {
            let tw = frame.measure(Font::ui(fonts.ui_small), tier);
            frame.text(
                Font::ui(fonts.ui_small),
                (
                    title_r.right() - tw,
                    fonts.ui_baseline(title_r, fonts.ui_small),
                ),
                tier,
                p.text_dim,
                title_r,
            );
        }
        cy += 22.0;

        if snap.buckets.is_empty() {
            let msg = snap
                .error
                .as_deref()
                .unwrap_or(t!("ade-quota-unavailable"));
            let r = Rect::new(card.x + pad + 4.0, cy, inner_w - 4.0, 18.0);
            frame.text(
                Font::ui(fonts.ui_small),
                (r.x, fonts.ui_baseline(r, fonts.ui_small)),
                msg,
                if snap.error.is_some() {
                    p.warning
                } else {
                    p.text_dim
                },
                card,
            );
            cy += 24.0;
            continue;
        }

        for bucket in &snap.buckets {
            let row = Rect::new(card.x + pad + 2.0, cy, inner_w - 4.0, 18.0);
            let left_label = if bucket.group.eq_ignore_ascii_case(name) {
                bucket.label.clone()
            } else {
                format!("{} · {}", bucket.group, bucket.label)
            };
            let right_label = match bucket.resets_at {
                Some(ts) => t!(
                    "ade-quota-remaining-with-reset",
                    pct = format!("{:.0}", bucket.remaining_pct),
                    reset = winc_ade_runtime::format_countdown(ts, now),
                ),
                None => t!(
                    "ade-quota-remaining",
                    pct = format!("{:.0}", bucket.remaining_pct),
                ),
            };
            let rw = frame.measure(Font::ui(fonts.ui_small), &right_label);
            let fg = quota_tint(p, Some(bucket.remaining_pct));
            frame.text(
                Font::ui(fonts.ui_small),
                (row.x, fonts.ui_baseline(row, fonts.ui_small)),
                &left_label,
                p.text_muted,
                Rect::new(row.x, row.y, (row.w - rw - 8.0).max(0.0), row.h),
            );
            frame.text(
                Font::ui(fonts.ui_small),
                (row.right() - rw, fonts.ui_baseline(row, fonts.ui_small)),
                &right_label,
                fg,
                row,
            );
            // 进度条（展示剩余占比）
            let track = Rect::new(row.x, row.bottom() + 2.0, row.w, 6.0);
            frame.rect_clipped(track, 3.0, p.border.alpha(0.35), card);
            let frac = (bucket.remaining_pct / 100.0).clamp(0.0, 1.0) as f32;
            if frac > 0.005 {
                let fill_color = if bucket.remaining_pct < 20.0 {
                    p.error
                } else if bucket.remaining_pct < 50.0 {
                    p.warning
                } else {
                    p.accent
                };
                frame.rect_clipped(
                    Rect::new(track.x, track.y, (track.w * frac).max(4.0), track.h),
                    3.0,
                    fill_color,
                    track,
                );
            }
            cy += 34.0;
        }
        cy += 6.0;
    }

    hits
}
