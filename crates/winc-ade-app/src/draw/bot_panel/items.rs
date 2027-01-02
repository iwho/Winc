//! Bot 面板「任务单」页签与任务单卡片绘制。

use super::*;

pub(in crate::draw) fn draw_bot_panel_section_header(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    body: Rect,
    y: f32,
    title: &str,
    count: usize,
) -> f32 {
    let row = Rect::new(body.x, y, body.w, 20.0);
    let label = format!("{title} ({count})");
    frame.text(
        Font::ui(fonts.ui_small).bold(),
        (row.x + 2.0, fonts.ui_baseline(row, fonts.ui_small)),
        &label,
        p.text_dim,
        body,
    );
    row.bottom() + 4.0
}

pub(in crate::draw) fn verdict_label(verdict: BotItemVerdict) -> &'static str {
    match verdict {
        BotItemVerdict::Pass => t!("ade-bot-verdict-pass"),
        BotItemVerdict::ChangesRequested => t!("ade-bot-verdict-changes"),
        BotItemVerdict::Reject => t!("ade-bot-verdict-reject"),
    }
}

pub(in crate::draw) fn draw_bot_panel_items_tab(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    body: Rect,
    out: &mut DrawOutput,
) -> f32 {
    let mut y = body.y - state.bot_panel.scroll;
    let start_y = y;

    // 1. 待处理（received）
    y = draw_bot_panel_section_header(
        frame,
        p,
        fonts,
        body,
        y,
        t!("ade-bot-items-pending"),
        state.bot_panel.items.received.len(),
    );
    if state.bot_panel.items.received.is_empty() {
        let empty = Rect::new(body.x, y, body.w, 34.0);
        frame.rect_clipped(empty, RADIUS_ROW, p.group_bg, body);
        frame.text(
            Font::ui(fonts.ui_small),
            (empty.x + 10.0, fonts.ui_baseline(empty, fonts.ui_small)),
            t!("ade-bot-items-empty"),
            p.text_dim,
            body,
        );
        y = empty.bottom() + 10.0;
    } else {
        for item in &state.bot_panel.items.received {
            if state.bot_panel.focus == Some(item.id.as_str()) {
                out.bot_panel_scroll_to = Some(y - start_y);
            }
            y = draw_bot_item_card(frame, p, fonts, state, body, y, item, out);
        }
        y += 6.0;
    }

    // 2. 已发出（outgoing，非空才显示）
    if !state.bot_panel.items.outgoing.is_empty() {
        y = draw_bot_panel_section_header(
            frame,
            p,
            fonts,
            body,
            y,
            t!("ade-bot-items-sent"),
            state.bot_panel.items.outgoing.len(),
        );
        for item in &state.bot_panel.items.outgoing {
            if state.bot_panel.focus == Some(item.id.as_str()) {
                out.bot_panel_scroll_to = Some(y - start_y);
            }
            y = draw_bot_item_card(frame, p, fonts, state, body, y, item, out);
        }
        y += 6.0;
    }

    // 3. 已完成（done，默认折叠）
    if !state.bot_panel.items.done.is_empty() {
        let hdr_row = Rect::new(body.x, y, body.w, 22.0);
        let done_label = t!(
            "ade-bot-items-done-count",
            count = state.bot_panel.items.done.len(),
        );
        frame.text(
            Font::ui(fonts.ui_small).bold(),
            (hdr_row.x + 2.0, fonts.ui_baseline(hdr_row, fonts.ui_small)),
            &done_label,
            p.text_dim,
            body,
        );
        let toggle_label = if state.bot_panel.show_done {
            t!("ade-common-collapse")
        } else {
            t!("ade-common-expand")
        };
        let tw = frame.measure(Font::ui(fonts.ui_small), toggle_label) + 12.0;
        let toggle_rect = Rect::new(hdr_row.right() - tw, hdr_row.y + 1.0, tw, 18.0);
        draw_bot_panel_pill(
            frame,
            p,
            fonts,
            toggle_rect,
            body,
            toggle_label,
            false,
            false,
            state.hover,
        );
        push_hit(out, toggle_rect, body, HitTarget::ToggleBotItemSectionDone);
        y = hdr_row.bottom() + 4.0;

        if state.bot_panel.show_done {
            for item in &state.bot_panel.items.done {
                if state.bot_panel.focus == Some(item.id.as_str()) {
                    out.bot_panel_scroll_to = Some(y - start_y);
                }
                y = draw_bot_item_card(frame, p, fonts, state, body, y, item, out);
            }
        }
    }

    (y - start_y).max(0.0)
}

// Drawing helpers receive explicit geometry and interaction state.
#[allow(clippy::too_many_arguments)]
pub(in crate::draw) fn draw_bot_item_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    body: Rect,
    y: f32,
    item: &BotItemRecord,
    out: &mut DrawOutput,
) -> f32 {
    let is_open = item.status == BotItemStatus::Open;
    let pad = 8.0;
    let inner_w = (body.w - pad * 2.0).max(40.0);
    let font_small = Font::ui(fonts.ui_small);
    let font_ui = Font::ui(fonts.ui);

    let note_lines: Vec<String> = if item.note.trim().is_empty() {
        Vec::new()
    } else {
        let mut lines = wrap_lines(frame, item.note.trim(), fonts.ui_small, inner_w);
        lines.truncate(2);
        lines
    };

    let inline_complete = matches!(
        state.bot_panel.inline_action,
        Some(crate::BotItemInlineAction::Complete(id)) if id == &item.id
    );
    let inline_reassign = matches!(
        state.bot_panel.inline_action,
        Some(crate::BotItemInlineAction::Reassign(id)) if id == &item.id
    );
    let has_verdict_row = item.verdict.is_some();

    let mut card_h = pad + 18.0 + 16.0; // title + meta
    if has_verdict_row {
        card_h += 18.0;
    }
    if !note_lines.is_empty() {
        card_h += note_lines.len() as f32 * 15.0 + 2.0;
    }
    if is_open {
        card_h += 26.0;
        if inline_complete || inline_reassign {
            card_h += 26.0;
        }
    }
    card_h += pad;

    let card = Rect::new(body.x, y, body.w, card_h);
    let next_y = card.bottom() + 6.0;
    if card.bottom() < body.y - 20.0 || card.y > body.bottom() + 20.0 {
        return next_y;
    }

    draw_surface(
        frame,
        card,
        p.group_bg,
        p.border.alpha(0.28),
        RADIUS_ROW,
        body,
    );

    let mut cy = card.y + pad;

    // 标题行：[审查]/[任务] + 标题（有 worktree 时可点击跳转）
    let kind_label = match item.kind {
        BotItemKind::Review => t!("ade-bot-kind-review"),
        BotItemKind::Task => t!("ade-bot-kind-task"),
        BotItemKind::Merge => t!("ade-bot-kind-merge"),
        BotItemKind::Plan => t!("ade-bot-kind-plan"),
    };
    let kind_w = frame.measure(font_small, kind_label) + 4.0;
    let kind_rect = Rect::new(card.x + pad, cy, kind_w, 16.0);
    frame.text(
        font_small.bold(),
        (kind_rect.x, fonts.ui_baseline(kind_rect, fonts.ui_small)),
        kind_label,
        if item.kind == BotItemKind::Review {
            p.accent
        } else {
            p.text_muted
        },
        body,
    );
    let title_x = kind_rect.right() + 4.0;
    let title_max_w = (card.right() - pad - title_x).max(20.0);
    let title_txt = ellipsize(frame, &item.title, fonts.ui, title_max_w);
    let title_rect = Rect::new(title_x, cy - 1.0, title_max_w, 18.0);
    let title_hovered = item.worktree.is_some()
        && title_rect.contains(state.hover.0, state.hover.1)
        && body.contains(state.hover.0, state.hover.1);
    frame.text(
        font_ui.bold(),
        (title_rect.x, fonts.ui_baseline(title_rect, fonts.ui)),
        &title_txt,
        if title_hovered { p.accent } else { p.text },
        body,
    );
    if let Some(wt) = item.worktree.as_ref() {
        push_hit(
            out,
            title_rect,
            body,
            HitTarget::JumpBotItemWorktree(wt.clone()),
        );
    }
    cy += 18.0;

    // 元信息行：from → to · v{version} · 可选 worktree 短名
    let wt_suffix = item
        .worktree
        .as_ref()
        .and_then(|wt| wt.file_name())
        .map(|n| format!(" · {}", n.to_string_lossy()))
        .unwrap_or_default();
    let meta = format!(
        "{} → {} · v{}{}",
        item.from_bot, item.to_bot, item.version, wt_suffix
    );
    let meta_txt = ellipsize(frame, &meta, fonts.ui_small, inner_w);
    let meta_rect = Rect::new(card.x + pad, cy, inner_w, 15.0);
    frame.text(
        font_small,
        (meta_rect.x, fonts.ui_baseline(meta_rect, fonts.ui_small)),
        &meta_txt,
        p.text_dim,
        body,
    );
    cy += 16.0;

    // 可选 verdict 徽章
    if let Some(verdict) = item.verdict {
        let vl = verdict_label(verdict);
        let vw = frame.measure(font_small, vl) + 12.0;
        let vr = Rect::new(card.x + pad, cy, vw, 16.0);
        let vcol = match verdict {
            BotItemVerdict::Pass => p.accent,
            BotItemVerdict::ChangesRequested => p.text,
            BotItemVerdict::Reject => p.error,
        };
        frame.rect_clipped(vr, RADIUS_ROW - 1.0, vcol.alpha(0.16), body);
        frame.text(
            font_small,
            (vr.x + 6.0, fonts.ui_baseline(vr, fonts.ui_small)),
            vl,
            vcol,
            body,
        );
        cy += 18.0;
    }

    // 可选 note 摘要
    if !note_lines.is_empty() {
        for line in &note_lines {
            let lr = Rect::new(card.x + pad, cy, inner_w, 15.0);
            frame.text(
                font_small,
                (lr.x, fonts.ui_baseline(lr, fonts.ui_small)),
                line,
                p.text_muted,
                body,
            );
            cy += 15.0;
        }
        cy += 2.0;
    }

    // Open 操作按钮行
    if is_open {
        cy += 4.0;
        let btn_h = 20.0;
        let managed = matches!(item.kind, BotItemKind::Merge | BotItemKind::Plan);
        let done_label = if managed {
            t!("ade-bot-action-open-delivery")
        } else {
            t!("ade-bot-action-done")
        };
        let done_w = frame.measure(font_small, done_label) + 14.0;
        let done_btn = Rect::new(card.x + pad, cy, done_w, btn_h);
        draw_bot_panel_pill(
            frame,
            p,
            fonts,
            done_btn,
            body,
            done_label,
            inline_complete,
            false,
            state.hover,
        );
        push_hit(
            out,
            done_btn,
            body,
            if managed {
                HitTarget::SelectView(MainView::Delivery)
            } else {
                HitTarget::ToggleBotItemActionComplete(item.id.clone())
            },
        );

        if managed {
            return next_y;
        }
        let reassign_label = t!("ade-bot-action-reassign");
        let reassign_w = frame.measure(font_small, reassign_label) + 14.0;
        let reassign_btn = Rect::new(done_btn.right() + 6.0, cy, reassign_w, btn_h);
        draw_bot_panel_pill(
            frame,
            p,
            fonts,
            reassign_btn,
            body,
            reassign_label,
            inline_reassign,
            false,
            state.hover,
        );
        push_hit(
            out,
            reassign_btn,
            body,
            HitTarget::ToggleBotItemActionReassign(item.id.clone()),
        );

        if let Some(wt) = item.worktree.as_ref() {
            let jump_label = t!("ade-bot-action-jump-worktree");
            let jw = frame.measure(font_small, jump_label) + 12.0;
            if reassign_btn.right() + 6.0 + jw <= card.right() - pad {
                let jump_btn = Rect::new(card.right() - pad - jw, cy, jw, btn_h);
                draw_bot_panel_pill(
                    frame,
                    p,
                    fonts,
                    jump_btn,
                    body,
                    jump_label,
                    false,
                    true,
                    state.hover,
                );
                push_hit(
                    out,
                    jump_btn,
                    body,
                    HitTarget::JumpBotItemWorktree(wt.clone()),
                );
            }
        }
        cy += btn_h + 6.0;

        if inline_complete {
            let mut px = card.x + pad;
            if item.kind == BotItemKind::Review {
                for (label, verdict) in [
                    (t!("ade-bot-verdict-pass"), BotItemVerdict::Pass),
                    (
                        t!("ade-bot-verdict-changes"),
                        BotItemVerdict::ChangesRequested,
                    ),
                    (t!("ade-bot-verdict-reject"), BotItemVerdict::Reject),
                ] {
                    let pw = frame.measure(font_small, label) + 12.0;
                    let pr = Rect::new(px, cy, pw, btn_h);
                    draw_bot_panel_pill(
                        frame,
                        p,
                        fonts,
                        pr,
                        body,
                        label,
                        false,
                        verdict == BotItemVerdict::Pass,
                        state.hover,
                    );
                    push_hit(
                        out,
                        pr,
                        body,
                        HitTarget::CompleteBotItem {
                            id: item.id.clone(),
                            verdict: Some(verdict),
                            expected_version: item.version,
                        },
                    );
                    px = pr.right() + 4.0;
                }
            } else {
                let label = t!("ade-bot-action-confirm-done");
                let pw = frame.measure(font_small, label) + 14.0;
                let pr = Rect::new(px, cy, pw, btn_h);
                draw_bot_panel_pill(frame, p, fonts, pr, body, label, true, false, state.hover);
                push_hit(
                    out,
                    pr,
                    body,
                    HitTarget::CompleteBotItem {
                        id: item.id.clone(),
                        verdict: None,
                        expected_version: item.version,
                    },
                );
            }
        } else if inline_reassign {
            let mut px = card.x + pad;
            let mut any = false;
            for bot in state.bots {
                if bot.id == item.to_bot {
                    continue;
                }
                any = true;
                let label = ellipsize(frame, &bot.name, fonts.ui_small, 72.0);
                let pw = frame.measure(font_small, &label) + 12.0;
                if px + pw > card.right() - pad {
                    break;
                }
                let pr = Rect::new(px, cy, pw, btn_h);
                draw_bot_panel_pill(frame, p, fonts, pr, body, &label, false, true, state.hover);
                push_hit(
                    out,
                    pr,
                    body,
                    HitTarget::ReassignBotItem {
                        id: item.id.clone(),
                        to_bot: bot.id.clone(),
                        expected_version: item.version,
                    },
                );
                px = pr.right() + 4.0;
            }
            if !any {
                frame.text(
                    font_small,
                    (
                        px,
                        fonts.ui_baseline(Rect::new(px, cy, inner_w, btn_h), fonts.ui_small),
                    ),
                    t!("ade-bot-no-reassign-target"),
                    p.text_dim,
                    body,
                );
            }
        }
    }

    next_y
}
