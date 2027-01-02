//! 中栏会话视图（欢迎页、Krabo Logo、客户端选择器、内联提示与对话流）。

use super::*;

pub(super) fn draw_session_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    out: &mut DrawOutput,
) {
    let main = state.layout.main.inset(1.0, 1.0);
    let hdr = Rect::new(main.x, main.y, main.w, PANE_HEADER_HEIGHT.min(main.h));
    // 右侧 Diff 闭合时，中间卡片右上角需要避让原生窗口控制按钮。
    let right_inset = if state.layout.diff.is_none() {
        (state.controls_right_inset - ISLAND_MARGIN).max(8.0)
    } else {
        10.0
    };

    // 极淡底线分隔顶部 Tab 栏
    frame.rect(
        Rect::new(
            hdr.x + 12.0,
            hdr.bottom() - 1.0,
            (hdr.w - 24.0).max(0.0),
            1.0,
        ),
        p.border.alpha(0.28),
    );

    // Diff 折叠时在主区右上角提供快捷展开按钮
    if state.layout.diff.is_none() {
        let toggle = Rect::new(
            hdr.right() - right_inset - BUTTON_SMALL,
            hdr.y + 6.0,
            BUTTON_SMALL,
            BUTTON_SMALL,
        );
        draw_icon_btn(frame, p, toggle, state.hover, hdr, |f, c, col, cl| {
            icons::code(f, c, col, cl);
        });
        push_top_hit(out, toggle, HitTarget::ToggleDiff);
    }

    // 顶部 Tab 条：仅展示当前工作树下的会话（不再重复标注当前工作区名称）。
    let wt_sessions: Vec<&SessionRecord> = match state.selected_worktree {
        Some(wt) => state
            .snapshot
            .sessions
            .iter()
            .filter(|s| &s.worktree_path == wt)
            .collect(),
        None => Vec::new(),
    };
    let active: Option<&SessionRecord> = state
        .snapshot
        .active_session
        .as_deref()
        .and_then(|id| wt_sessions.iter().copied().find(|s| s.id == id))
        .or_else(|| wt_sessions.first().copied());

    let tab_limit_x = hdr.right()
        - right_inset
        - if state.layout.diff.is_none() {
            BUTTON_SMALL + 8.0
        } else {
            4.0
        };
    let mut tx = hdr.x + 8.0;
    let tab_y = hdr.y + (hdr.h - TAB_HEIGHT) * 0.5;
    for s in &wt_sessions {
        let is_active = active.is_some_and(|a| a.id == s.id);
        let label = ellipsize(frame, &s.title, fonts.ui_small, 132.0);
        let tw = (frame.measure(Font::ui(fonts.ui_small), &label) + 50.0).clamp(86.0, 176.0);
        if tx + tw > tab_limit_x - BUTTON_SMALL - 6.0 {
            break;
        }
        let tab_rect = Rect::new(tx, tab_y, tw, TAB_HEIGHT);
        let hovered = tab_rect.contains(state.hover.0, state.hover.1);
        if is_active {
            draw_winc_surface(frame, tab_rect, p.tab_fill, p.tab_edge, RADIUS_TAB, hdr);
        } else if hovered {
            frame.rect_clipped(tab_rect, RADIUS_TAB, p.hover, hdr);
        }
        draw_backend_glyph(
            frame,
            p,
            fonts,
            s.backend,
            (tab_rect.x + 13.0, tab_rect.y + tab_rect.h * 0.5),
            if is_active { p.text } else { p.text_muted },
            tab_rect,
        );
        frame.text(
            Font::ui(fonts.ui_small),
            (
                tab_rect.x + 25.0,
                fonts.ui_baseline(tab_rect, fonts.ui_small),
            ),
            &label,
            if is_active { p.text } else { p.text_muted },
            tab_rect,
        );
        push_top_hit(out, tab_rect, HitTarget::SelectSession(s.id.clone()));

        if is_active || hovered {
            let close_rect = Rect::new(tab_rect.right() - 20.0, tab_rect.y + 4.0, 18.0, 18.0);
            draw_tiny_icon(frame, p, close_rect, state.hover, hdr, |f, c, col, cl| {
                icons::close(f, c, 7.5, col, cl);
            });
            push_top_hit(out, close_rect, HitTarget::CloseSession(s.id.clone()));
        }
        tx += tw + TAB_GAP;
    }

    // 顶部 `+` 新建会话按钮（点击弹出客户端选择菜单：Codex / Claude / Antigravity / OpenCode）
    let plus_rect = Rect::new(
        tx.min(tab_limit_x - BUTTON_SMALL),
        hdr.y + 6.0,
        BUTTON_SMALL,
        BUTTON_SMALL,
    );
    if plus_rect.right() <= tab_limit_x + 1.0 && state.selected_worktree.is_some() {
        draw_winc_button(
            frame,
            p,
            plus_rect,
            hdr,
            plus_rect.contains(state.hover.0, state.hover.1),
            state.client_picker_open,
        );
        icons::plus(
            frame,
            (
                plus_rect.x + plus_rect.w * 0.5,
                plus_rect.y + plus_rect.h * 0.5,
            ),
            9.5,
            if state.client_picker_open || plus_rect.contains(state.hover.0, state.hover.1) {
                p.text
            } else {
                p.text_muted
            },
            hdr,
        );
        push_top_hit(out, plus_rect, HitTarget::ToggleClientPicker);
    }

    let Some(session) = active else {
        let body = Rect::new(
            main.x,
            hdr.bottom(),
            main.w,
            (main.bottom() - hdr.bottom()).max(0.0),
        );
        draw_welcome_state(frame, p, fonts, body, state.hover, out);
        if state.client_picker_open {
            draw_client_picker_popover(
                frame,
                p,
                fonts,
                state.client_order,
                plus_rect,
                main,
                state.hover,
                out,
                false,
                None,
                HitTarget::NewSessionWithBackend,
            );
        }
        return;
    };

    // 阅读与输入居中约束（宽屏更优雅）
    let pad_x = 18.0;
    let max_col = 820.0;
    let col_w = (main.w - pad_x * 2.0).max(100.0).min(max_col);
    let col_x = main.x + (main.w - col_w) * 0.5;

    // 底部复用经典 Winc 对话框样式（`composer.rs`：group_bg + accent/border 1px 描边 + RADIUS_ROW + 3.0 + 底部工具栏）
    let composer_pad = 10.0;
    let composer_pad_y = 8.0;
    let comp_h = COMPOSER_HEIGHT.min((main.h - hdr.h - 24.0).max(68.0));
    let comp_box = Rect::new(col_x, main.bottom() - comp_h - 12.0, col_w, comp_h);
    let focused = state.focus == FocusTarget::Composer;
    let edge = if focused {
        p.accent.alpha(0.5)
    } else {
        p.border
    };
    draw_winc_surface(frame, comp_box, p.group_bg, edge, RADIUS_ROW + 3.0, main);

    let footer = Rect::new(
        comp_box.x + composer_pad,
        comp_box.bottom() - BUTTON_SMALL - composer_pad_y,
        (comp_box.w - 2.0 * composer_pad).max(0.0),
        BUTTON_SMALL,
    );
    let input_rect = Rect::new(
        comp_box.x + composer_pad,
        comp_box.y + composer_pad_y,
        (comp_box.w - 2.0 * composer_pad).max(40.0),
        (footer.y - (comp_box.y + composer_pad_y) - 4.0).max(24.0),
    );
    let placeholder = t!("ade-session-placeholder", client = session.backend.name());
    let caret_rect = draw_text_field_multiline(
        frame,
        p,
        fonts,
        input_rect,
        state.composer,
        &placeholder,
        focused,
        if focused { state.ime_preedit } else { None },
        comp_box,
    );
    if focused {
        out.ime_cursor = caret_rect;
    }
    out.hits.push(HitRegion {
        rect: input_rect,
        target: HitTarget::Composer,
    });

    // 底部左：权限与客户端信息（沿用 Winc `draw_winc_button`）
    let client_lbl = session.backend.name();
    let client_w = frame.measure(Font::ui(fonts.ui_small), client_lbl) + 22.0;
    let client_rect = Rect::new(footer.x, footer.y, client_w, footer.h);
    draw_winc_button(
        frame,
        p,
        client_rect,
        footer,
        client_rect.contains(state.hover.0, state.hover.1),
        false,
    );
    frame.text(
        Font::ui(fonts.ui_small),
        (
            client_rect.x + 6.0,
            fonts.ui_baseline(client_rect, fonts.ui_small),
        ),
        client_lbl,
        p.text_muted,
        footer,
    );
    icons::chevron(
        frame,
        (
            client_rect.right() - 8.0,
            client_rect.y + client_rect.h * 0.5,
        ),
        6.0,
        icons::Direction::Down,
        p.text_muted,
        footer,
    );
    out.hits.push(HitRegion {
        rect: client_rect,
        target: HitTarget::ToggleClientPicker,
    });

    // 底部右：`变更` + `发送` / `停止`（与 Winc composer.rs 完全一致的底栏布局）
    let is_running = session.status == SessionStatus::Running;
    let send_label = if is_running {
        t!("ade-session-stop")
    } else {
        t!("ade-session-send")
    };
    let send_w = (frame.measure(Font::ui(fonts.ui_small), send_label) + 18.0).max(52.0);
    let send_rect = Rect::new(footer.right() - send_w, footer.y, send_w, footer.h);
    draw_winc_button(
        frame,
        p,
        send_rect,
        footer,
        send_rect.contains(state.hover.0, state.hover.1),
        !is_running,
    );
    let stw = frame.measure(Font::ui(fonts.ui_small), send_label);
    frame.text(
        Font::ui(fonts.ui_small),
        (
            send_rect.x + (send_rect.w - stw) * 0.5,
            fonts.ui_baseline(send_rect, fonts.ui_small),
        ),
        send_label,
        if is_running { p.error } else { p.text },
        footer,
    );
    out.hits.push(HitRegion {
        rect: send_rect,
        target: if is_running {
            HitTarget::StopTurn
        } else {
            HitTarget::SendPrompt
        },
    });

    let changes_label = t!("ade-session-changes");
    let changes_w = frame.measure(Font::ui(fonts.ui_small), changes_label) + 16.0;
    let changes_rect = Rect::new(send_rect.x - 4.0 - changes_w, footer.y, changes_w, footer.h);
    draw_winc_button(
        frame,
        p,
        changes_rect,
        footer,
        changes_rect.contains(state.hover.0, state.hover.1),
        state.diff_open,
    );
    let ctw = frame.measure(Font::ui(fonts.ui_small), changes_label);
    frame.text(
        Font::ui(fonts.ui_small),
        (
            changes_rect.x + (changes_rect.w - ctw) * 0.5,
            fonts.ui_baseline(changes_rect, fonts.ui_small),
        ),
        changes_label,
        if state.diff_open {
            p.text
        } else {
            p.text_muted
        },
        footer,
    );
    out.hits.push(HitRegion {
        rect: changes_rect,
        target: HitTarget::ToggleDiff,
    });

    // 转录滚动区
    let scroll_area = Rect::new(
        main.x,
        hdr.bottom(),
        main.w,
        (comp_box.y - 10.0 - hdr.bottom()).max(0.0),
    );
    let mut y = scroll_area.y + 14.0 - state.main_scroll;
    let entries = state
        .snapshot
        .transcripts
        .get(&session.id)
        .map_or(&[][..], Vec::as_slice);

    if entries.is_empty()
        && session.pending_approvals.is_empty()
        && session.pending_elicitations.is_empty()
    {
        let hint = t!("ade-session-ready-hint");
        let hw = frame.measure(Font::ui(fonts.ui), hint);
        frame.text(
            Font::ui(fonts.ui),
            (
                col_x + (col_w - hw) * 0.5,
                scroll_area.y + scroll_area.h * 0.46,
            ),
            hint,
            p.text_dim,
            scroll_area,
        );
    } else {
        for entry in entries {
            y += draw_transcript_card(frame, p, fonts, col_x, y, col_w, entry, scroll_area);
            y += 10.0;
        }
    }

    for &approval_id in &session.pending_approvals {
        let summary = state
            .snapshot
            .inbox
            .iter()
            .find(|i| i.kind == InboxKind::ApprovalPending && i.request_id == Some(approval_id))
            .map_or("Command / file approval required", |i| i.summary.as_str());
        y += draw_inline_prompt_card(
            frame,
            p,
            fonts,
            Rect::new(col_x, y, col_w, 66.0),
            t!("ade-session-needs-approval"),
            p.warning,
            summary,
            state.hover,
            scroll_area,
            out,
            HitTarget::RespondApproval {
                approval_id,
                decision: ApprovalDecision::Accept,
            },
            HitTarget::RespondApproval {
                approval_id,
                decision: ApprovalDecision::Decline,
            },
        ) + 10.0;
    }

    for &elicitation_id in &session.pending_elicitations {
        let summary = state
            .snapshot
            .inbox
            .iter()
            .find(|i| {
                i.kind == InboxKind::ElicitationPending && i.request_id == Some(elicitation_id)
            })
            .map_or("Agent requested input", |i| i.summary.as_str());
        y += draw_inline_prompt_card(
            frame,
            p,
            fonts,
            Rect::new(col_x, y, col_w, 66.0),
            t!("ade-session-needs-input"),
            p.accent,
            summary,
            state.hover,
            scroll_area,
            out,
            HitTarget::AcceptElicitation(elicitation_id),
            HitTarget::DeclineElicitation(elicitation_id),
        ) + 10.0;
    }

    let content_h = (y + state.main_scroll) - scroll_area.y + 12.0;
    out.main_max_scroll = (content_h - scroll_area.h).max(0.0);

    // 浮层最后绘制，保证命中优先级最高
    if state.client_picker_open {
        draw_client_picker_popover(
            frame,
            p,
            fonts,
            state.client_order,
            plus_rect,
            main,
            state.hover,
            out,
            false,
            None,
            HitTarget::NewSessionWithBackend,
        );
    }
}

pub(super) fn client_picker_popover_rect(
    anchor: Rect,
    bounds: Rect,
    align_right: bool,
    client_count: usize,
) -> Rect {
    let pop_w = 168.0_f32.min((bounds.w - 12.0).max(120.0));
    let pop_h = 26.0 + client_count as f32 * 28.0 + 6.0;
    let min_x = bounds.x + 4.0;
    let max_x = (bounds.right() - pop_w - if align_right { 6.0 } else { 8.0 }).max(min_x);
    let px = if align_right {
        (anchor.right() - pop_w).clamp(min_x, max_x)
    } else {
        anchor.x.clamp(bounds.x, max_x)
    };
    let min_y = bounds.y + 4.0;
    let max_y = (bounds.bottom() - pop_h - 4.0).max(min_y);
    let below_y = anchor.bottom() + 6.0;
    let above_y = anchor.y - 6.0 - pop_h;
    let py = if below_y + pop_h <= bounds.bottom() - 4.0 {
        below_y.max(min_y)
    } else if above_y >= min_y {
        above_y
    } else {
        below_y.clamp(min_y, max_y)
    };
    Rect::new(px, py, pop_w, pop_h)
}

pub(super) const WELCOME_BRAND_TITLE: &str = crate::APP_TITLE;
pub(super) fn welcome_brand_tagline() -> &'static str {
    t!("ade-welcome-tagline")
}
pub(super) fn welcome_hint() -> &'static str {
    t!("ade-welcome-hint")
}

// 与 `xtask/assets/krabo/icon.svg` 完全一致的 01 圆角代码双钳胶囊眼矢量参数。
pub(super) const KRABO_ICON_VIEWBOX: f32 = 1024.0;
pub(super) const KRABO_ICON_TILE_COLOR: Color = Color::hex(0xFD5541);
pub(super) const KRABO_ICON_INK_COLOR: Color = Color::hex(0x060D30);

/// 在 `rect` 内按 `xtask/assets/krabo/icon.svg` 1:1 比例绘制 Krabo 01 圆角代码双钳胶囊眼图标。
pub(super) fn draw_krabo_logo(frame: &mut Frame<'_>, rect: Rect, clip: Rect) {
    let size = rect.w.min(rect.h);
    if size <= 0.0 {
        return;
    }
    let s = size / KRABO_ICON_VIEWBOX;
    let ox = rect.x + (rect.w - size) * 0.5;
    let oy = rect.y + (rect.h - size) * 0.5;

    let tile = Rect::new(ox + 52.0 * s, oy + 52.0 * s, 920.0 * s, 920.0 * s);
    frame.rect_clipped(tile, 221.0 * s, KRABO_ICON_TILE_COLOR, clip);

    let mut brackets = cpui_render::Path::new();
    brackets
        .move_to(ox + 328.0 * s, oy + 388.0 * s)
        .line_to(ox + 181.0 * s, oy + 512.0 * s)
        .line_to(ox + 328.0 * s, oy + 636.0 * s)
        .move_to(ox + 696.0 * s, oy + 388.0 * s)
        .line_to(ox + 843.0 * s, oy + 512.0 * s)
        .line_to(ox + 696.0 * s, oy + 636.0 * s);
    let style = StrokeStyle::new(101.0 * s)
        .cap(LineCap::Round)
        .join(LineJoin::Round);
    frame.stroke_path(&brackets, style, KRABO_ICON_INK_COLOR, clip);

    let left_eye = Rect::new(ox + 400.5 * s, oy + 437.5 * s, 80.0 * s, 149.0 * s);
    let right_eye = Rect::new(ox + 543.5 * s, oy + 437.5 * s, 80.0 * s, 149.0 * s);
    frame.rect_clipped(left_eye, 40.0 * s, KRABO_ICON_INK_COLOR, clip);
    frame.rect_clipped(right_eye, 40.0 * s, KRABO_ICON_INK_COLOR, clip);
}

pub(super) struct WelcomeLayout {
    pub(super) logo: Rect,
    pub(super) title_size: f32,
    pub(super) title_row: Rect,
    pub(super) tagline_size: f32,
    pub(super) tagline_y: f32,
    pub(super) tagline_line_h: f32,
    pub(super) hint_y: f32,
    pub(super) hint_line_h: f32,
    pub(super) add_project: Rect,
    pub(super) new_session: Rect,
    #[cfg(test)]
    pub(super) stacked_buttons: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compute_welcome_layout(
    body: Rect,
    fonts: ShellFonts,
    tagline_line_count: usize,
    hint_line_count: usize,
) -> WelcomeLayout {
    let pad_x = 16.0_f32.min(body.w * 0.08);
    let avail_w = (body.w - pad_x * 2.0).max(24.0);
    let compact_h = body.h < 300.0;

    let logo_size = if body.w >= 460.0 && body.h >= 360.0 {
        64.0_f32
    } else if body.w >= 300.0 && body.h >= 260.0 {
        52.0
    } else {
        40.0
    }
    .min(avail_w)
    .min((body.h * 0.24).max(24.0));

    let title_size = fonts.ui + if body.w >= 460.0 { 9.0 } else { 6.0 };
    let tagline_size = fonts.ui + if body.w >= 460.0 { 1.0 } else { 0.0 };
    let title_h = (title_size * 1.25).ceil();
    let tagline_line_h = (tagline_size * 1.45).ceil();
    let hint_line_h = (fonts.ui_small * 1.5).ceil();

    let gap_logo_title = if compact_h { 10.0 } else { 14.0 };
    let gap_title_tagline = 6.0;
    let gap_tagline_hint = 10.0;
    let gap_hint_buttons = if compact_h { 12.0 } else { 18.0 };

    let btn_h = 28.0;
    let btn_gap = 12.0;
    let stacked_buttons = avail_w < 204.0;
    let (btn_w, buttons_h) = if stacked_buttons {
        (avail_w.min(140.0), btn_h * 2.0 + 8.0)
    } else if avail_w >= 212.0 {
        (100.0, btn_h)
    } else {
        (((avail_w - btn_gap) * 0.5).floor(), btn_h)
    };

    let tagline_h = tagline_line_count.max(1) as f32 * tagline_line_h;
    let hint_h = hint_line_count.max(1) as f32 * hint_line_h;
    let total_h = logo_size
        + gap_logo_title
        + title_h
        + gap_title_tagline
        + tagline_h
        + gap_tagline_hint
        + hint_h
        + gap_hint_buttons
        + buttons_h;

    let top_pad = 16.0_f32.min(body.h * 0.06);
    let max_start_y = (body.bottom() - top_pad - total_h).max(body.y + top_pad);
    let start_y = (body.y + (body.h - total_h) * 0.46).clamp(body.y + top_pad, max_start_y);

    let cx = body.x + body.w * 0.5;
    let logo = Rect::new(cx - logo_size * 0.5, start_y, logo_size, logo_size);
    let title_row = Rect::new(body.x + pad_x, logo.bottom() + gap_logo_title, avail_w, title_h);
    let tagline_y = title_row.bottom() + gap_title_tagline;
    let hint_y = tagline_y + tagline_h + gap_tagline_hint;
    let btn_y = hint_y + hint_h + gap_hint_buttons;

    let (add_project, new_session) = if stacked_buttons {
        let bx = cx - btn_w * 0.5;
        (
            Rect::new(bx, btn_y, btn_w, btn_h),
            Rect::new(bx, btn_y + btn_h + 8.0, btn_w, btn_h),
        )
    } else {
        let row_w = btn_w * 2.0 + btn_gap;
        let bx = cx - row_w * 0.5;
        (
            Rect::new(bx, btn_y, btn_w, btn_h),
            Rect::new(bx + btn_w + btn_gap, btn_y, btn_w, btn_h),
        )
    };

    WelcomeLayout {
        logo,
        title_size,
        title_row,
        tagline_size,
        tagline_y,
        tagline_line_h,
        hint_y,
        hint_line_h,
        add_project,
        new_session,
        #[cfg(test)]
        stacked_buttons,
    }
}

pub(super) fn draw_welcome_state(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    body: Rect,
    hover: (f32, f32),
    out: &mut DrawOutput,
) {
    if body.w <= 0.0 || body.h <= 0.0 {
        return;
    }
    let pad_x = 16.0_f32.min(body.w * 0.08);
    let max_text_w = (body.w - pad_x * 2.0).clamp(24.0, 460.0);
    let tagline_size = fonts.ui + if body.w >= 460.0 { 1.0 } else { 0.0 };
    let tagline_lines = wrap_lines(frame, welcome_brand_tagline(), tagline_size, max_text_w);
    let hint_lines = wrap_lines(frame, welcome_hint(), fonts.ui_small, max_text_w);

    let wl = compute_welcome_layout(body, fonts, tagline_lines.len(), hint_lines.len());
    draw_krabo_logo(frame, wl.logo, body);

    let title_text = ellipsize(frame, WELCOME_BRAND_TITLE, wl.title_size, max_text_w);
    let title_font = Font::ui(wl.title_size).bold();
    let tw = frame.measure(title_font, &title_text);
    frame.text(
        title_font,
        (
            body.x + (body.w - tw) * 0.5,
            fonts.ui_baseline(wl.title_row, wl.title_size),
        ),
        &title_text,
        p.text,
        body,
    );

    let tagline_font = Font::ui(wl.tagline_size);
    for (idx, line) in tagline_lines.iter().enumerate() {
        let row = Rect::new(
            body.x + pad_x,
            wl.tagline_y + idx as f32 * wl.tagline_line_h,
            (body.w - pad_x * 2.0).max(24.0),
            wl.tagline_line_h,
        );
        let lw = frame.measure(tagline_font, line);
        frame.text(
            tagline_font,
            (
                body.x + (body.w - lw) * 0.5,
                fonts.ui_baseline(row, wl.tagline_size),
            ),
            line,
            p.text_muted,
            body,
        );
    }

    let hint_font = Font::ui(fonts.ui_small);
    for (idx, line) in hint_lines.iter().enumerate() {
        let row = Rect::new(
            body.x + pad_x,
            wl.hint_y + idx as f32 * wl.hint_line_h,
            (body.w - pad_x * 2.0).max(24.0),
            wl.hint_line_h,
        );
        let lw = frame.measure(hint_font, line);
        frame.text(
            hint_font,
            (
                body.x + (body.w - lw) * 0.5,
                fonts.ui_baseline(row, fonts.ui_small),
            ),
            line,
            p.text_dim,
            body,
        );
    }

    draw_pill_button(
        frame,
        p,
        fonts,
        wl.add_project,
        t!("ade-welcome-add-project"),
        false,
        hover,
        body,
    );
    draw_pill_button(
        frame,
        p,
        fonts,
        wl.new_session,
        t!("ade-welcome-new-session"),
        true,
        hover,
        body,
    );
    push_hit(out, wl.add_project, body, HitTarget::AddProject);
    push_hit(out, wl.new_session, body, HitTarget::ToggleClientPicker);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_client_picker_popover(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    clients: [Backend; 4],
    anchor: Rect,
    clip: Rect,
    hover: (f32, f32),
    out: &mut DrawOutput,
    align_right: bool,
    dismiss_bounds: Option<Rect>,
    target_for: impl Fn(Backend) -> HitTarget,
) {
    let pop = client_picker_popover_rect(anchor, clip, align_right, clients.len());
    if let Some(full_bounds) = dismiss_bounds {
        out.hits.push(HitRegion {
            rect: full_bounds,
            target: HitTarget::ClosePopovers,
        });
    }
    draw_winc_surface(frame, pop, p.popup_bg, p.popup_border, RADIUS_POPUP, clip);
    frame.text(
        Font::ui(fonts.ui_small).bold(),
        (pop.x + 12.0, pop.y + 18.0),
        t!("ade-welcome-pick-client"),
        p.text_muted,
        clip,
    );
    let mut ry = pop.y + 26.0;
    for backend in clients {
        let row = Rect::new(pop.x + 6.0, ry, pop.w - 12.0, 26.0);
        draw_winc_button(frame, p, row, clip, row.contains(hover.0, hover.1), false);
        draw_backend_glyph(
            frame,
            p,
            fonts,
            backend,
            (row.x + 14.0, row.y + row.h * 0.5),
            p.text,
            clip,
        );
        frame.text(
            Font::ui(fonts.ui),
            (row.x + 28.0, fonts.ui_baseline(row, fonts.ui)),
            backend.name(),
            p.text,
            clip,
        );
        out.hits.push(HitRegion {
            rect: row,
            target: target_for(backend),
        });
        ry += 28.0;
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_inline_prompt_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    card: Rect,
    title: &str,
    accent: Color,
    summary: &str,
    hover: (f32, f32),
    clip: Rect,
    out: &mut DrawOutput,
    accept_target: HitTarget,
    decline_target: HitTarget,
) -> f32 {
    if card.bottom() >= clip.y && card.y <= clip.bottom() {
        draw_surface(frame, card, p.group_bg, accent.alpha(0.5), RADIUS_TAB, clip);
        frame.text(
            Font::ui(fonts.ui).bold(),
            (card.x + 12.0, card.y + 21.0),
            title,
            accent,
            clip,
        );
        let txt = ellipsize(frame, summary, fonts.code, (card.w - 196.0).max(20.0));
        frame.text(
            Font::mono(fonts.code),
            (card.x + 12.0, card.y + 44.0),
            &txt,
            p.text_muted,
            clip,
        );
        let accept = Rect::new(card.right() - 160.0, card.y + 22.0, 70.0, 24.0);
        let decline = Rect::new(card.right() - 82.0, card.y + 22.0, 70.0, 24.0);
        draw_pill_button(frame, p, fonts, accept, "Accept", true, hover, clip);
        draw_pill_button(frame, p, fonts, decline, "Decline", false, hover, clip);
        push_hit(out, accept, clip, accept_target);
        push_hit(out, decline, clip, decline_target);
    }
    card.h
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_transcript_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    x: f32,
    y: f32,
    w: f32,
    entry: &TranscriptEntry,
    clip: Rect,
) -> f32 {
    let role_label = match entry.kind {
        TranscriptKind::User => "You",
        TranscriptKind::Message => "Agent",
        TranscriptKind::Commentary => "Note",
        TranscriptKind::Command => "Command",
        TranscriptKind::FileChange => "Files",
        TranscriptKind::Tool => "Tool",
        TranscriptKind::Error => "Error",
    };
    let role_color = match entry.kind {
        TranscriptKind::User => p.accent,
        TranscriptKind::Error => p.error,
        TranscriptKind::Command | TranscriptKind::Tool => p.text_dim,
        _ => p.text_muted,
    };
    let (card_bg, edge) = match entry.kind {
        TranscriptKind::User => (p.selected_inactive, p.accent.alpha(0.22)),
        TranscriptKind::Error => (p.group_bg, p.error.alpha(0.4)),
        TranscriptKind::Command | TranscriptKind::FileChange => (p.group_bg, p.border.alpha(0.30)),
        _ => (p.editor_bg, Color::hex(0x000000).alpha(0.0)),
    };

    let body = if entry.text.is_empty() {
        entry.output.as_str()
    } else {
        entry.text.as_str()
    };
    let lines = wrap_lines(frame, body, fonts.ui, (w - 28.0).max(40.0));
    let output_lines = if !entry.output.is_empty() && !entry.text.is_empty() {
        wrap_lines(frame, &entry.output, fonts.code, (w - 32.0).max(40.0))
    } else {
        Vec::new()
    };
    let line_h = fonts.ui_line_height.max(17.0);
    let mono_h = fonts.mono_line_height.max(16.0);
    let total_h = 24.0
        + lines.len().max(1) as f32 * line_h
        + if output_lines.is_empty() {
            0.0
        } else {
            12.0 + output_lines.len() as f32 * mono_h
        }
        + 10.0;

    let rect = Rect::new(x, y, w, total_h);
    if rect.bottom() >= clip.y && rect.y <= clip.bottom() {
        if entry.kind != TranscriptKind::Message {
            draw_surface(frame, rect, card_bg, edge, RADIUS_TAB, clip);
        }
        frame.text(
            Font::ui(fonts.ui_small).bold(),
            (x + 12.0, y + 17.0),
            role_label,
            role_color,
            clip,
        );
        let mut ly = y + 25.0;
        let mut in_code = false;
        for line in &lines {
            if line.trim_start().starts_with("```") {
                in_code = !in_code;
                continue;
            }
            if in_code {
                frame.rect_clipped(
                    Rect::new(x + 10.0, ly - 1.0, w - 20.0, line_h),
                    3.0,
                    p.group_bg,
                    clip,
                );
                frame.text(
                    Font::mono(fonts.code),
                    (x + 14.0, ly + line_h - 4.0),
                    line,
                    p.text,
                    clip,
                );
            } else {
                frame.text(
                    Font::ui(fonts.ui),
                    (x + 12.0, ly + line_h - 4.0),
                    line,
                    p.text,
                    clip,
                );
            }
            ly += line_h;
        }
        if !output_lines.is_empty() {
            ly += 4.0;
            let box_h = output_lines.len() as f32 * mono_h + 6.0;
            frame.rect_clipped(
                Rect::new(x + 10.0, ly, w - 20.0, box_h),
                RADIUS_ROW,
                p.sidebar_bg,
                clip,
            );
            ly += 3.0;
            for line in &output_lines {
                frame.text(
                    Font::mono(fonts.code),
                    (x + 14.0, ly + mono_h - 4.0),
                    line,
                    p.text_muted,
                    clip,
                );
                ly += mono_h;
            }
        }
    }
    total_h
}
