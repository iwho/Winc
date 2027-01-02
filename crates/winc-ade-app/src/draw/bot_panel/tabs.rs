//! Bot 面板「会话 / 派工 / 文件」页签绘制。

use super::*;

pub(in crate::draw) fn dispatch_status_label(status: DispatchStatus) -> &'static str {
    match status {
        DispatchStatus::Queued => t!("ade-dispatch-status-queued"),
        DispatchStatus::Running => t!("ade-dispatch-status-running"),
        DispatchStatus::Completed => t!("ade-dispatch-status-completed"),
        DispatchStatus::Failed => t!("ade-dispatch-status-failed"),
    }
}

pub(in crate::draw) fn draw_bot_panel_chats_tab(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    body: Rect,
    out: &mut DrawOutput,
) -> f32 {
    let mut y = body.y - state.bot_panel.scroll;
    let start_y = y;

    if state.bot_panel.sessions.is_empty() && state.bot_panel.dispatches.is_empty() {
        let empty = Rect::new(body.x, y, body.w, 40.0);
        frame.rect_clipped(empty, RADIUS_ROW, p.group_bg, body);
        frame.text(
            Font::ui(fonts.ui_small),
            (empty.x + 10.0, fonts.ui_baseline(empty, fonts.ui_small)),
            t!("ade-bot-chats-empty"),
            p.text_dim,
            body,
        );
        return empty.bottom() - start_y;
    }

    // 1. 会话（Sessions）
    if !state.bot_panel.sessions.is_empty() {
        y = draw_bot_panel_section_header(
            frame,
            p,
            fonts,
            body,
            y,
            t!("ade-bot-section-chats"),
            state.bot_panel.sessions.len(),
        );
        for s in &state.bot_panel.sessions {
            y = draw_bot_session_card(frame, p, fonts, state, body, y, s, out);
        }
        y += 6.0;
    }

    // 2. 派工（Dispatches）
    if !state.bot_panel.dispatches.is_empty() {
        y = draw_bot_panel_section_header(
            frame,
            p,
            fonts,
            body,
            y,
            t!("ade-bot-section-dispatches"),
            state.bot_panel.dispatches.len(),
        );
        for d in &state.bot_panel.dispatches {
            y = draw_bot_dispatch_card(frame, p, fonts, state, body, y, d, out);
        }
    }

    (y - start_y).max(0.0)
}

#[allow(clippy::too_many_arguments)]
pub(in crate::draw) fn draw_bot_session_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    body: Rect,
    y: f32,
    s: &ShellAgentSession,
    out: &mut DrawOutput,
) -> f32 {
    let pad = 8.0;
    let card_h = pad + 18.0 + 16.0 + pad;
    let card = Rect::new(body.x, y, body.w, card_h);
    let next_y = card.bottom() + 6.0;
    if card.bottom() < body.y - 20.0 || card.y > body.bottom() + 20.0 {
        return next_y;
    }

    let hovered =
        card.contains(state.hover.0, state.hover.1) && body.contains(state.hover.0, state.hover.1);
    let bg = if s.active {
        p.selected_inactive
    } else if hovered {
        p.hover
    } else {
        p.group_bg
    };
    draw_surface(frame, card, bg, p.border.alpha(0.28), RADIUS_ROW, body);

    let font_ui = Font::ui(fonts.ui);
    let font_small = Font::ui(fonts.ui_small);
    let cy = card.y + pad;

    // 标题行：状态圆点/spinner + 客户端图标 + 标题
    let status_cx = card.x + pad + 4.0;
    let status_cy = cy + 8.0;
    if s.waiting {
        frame.rect_clipped(
            Rect::new(status_cx - 3.0, status_cy - 3.0, 6.0, 6.0),
            3.0,
            p.warning,
            body,
        );
    } else if s.running {
        icons::spinner(
            frame,
            (status_cx, status_cy),
            4.5,
            icons::spin_turn() * 0.5,
            p.accent,
            body,
        );
        out.nav_animating = true;
    } else if s.failed {
        frame.rect_clipped(
            Rect::new(status_cx - 3.0, status_cy - 3.0, 6.0, 6.0),
            3.0,
            p.error,
            body,
        );
    } else {
        frame.rect_clipped(
            Rect::new(status_cx - 2.5, status_cy - 2.5, 5.0, 5.0),
            2.5,
            p.text_dim,
            body,
        );
    }

    draw_client_icon(
        frame,
        s.backend_key,
        (card.x + pad + 18.0, status_cy),
        12.0,
        if s.active || hovered {
            p.text
        } else {
            p.text_muted
        },
        body,
    );

    let status_hint = if s.waiting {
        t!("ade-bot-chat-waiting")
    } else if s.running {
        t!("ade-bot-chat-running")
    } else if s.failed {
        t!("ade-bot-chat-error")
    } else {
        ""
    };
    let hint_w = if status_hint.is_empty() {
        0.0
    } else {
        frame.measure(font_small, status_hint) + 8.0
    };
    let title_x = card.x + pad + 29.0;
    let title_max_w = (card.right() - pad - hint_w - title_x).max(20.0);
    let title_txt = ellipsize(frame, &s.title, fonts.ui, title_max_w);
    let title_rect = Rect::new(title_x, cy - 1.0, title_max_w, 18.0);
    frame.text(
        font_ui.bold(),
        (title_rect.x, fonts.ui_baseline(title_rect, fonts.ui)),
        &title_txt,
        p.text,
        body,
    );
    if !status_hint.is_empty() {
        let h_col = if s.waiting {
            p.warning
        } else if s.running {
            p.accent
        } else {
            p.error
        };
        let hr = Rect::new(card.right() - pad - hint_w + 4.0, cy, hint_w - 4.0, 16.0);
        frame.text(
            font_small,
            (hr.x, fonts.ui_baseline(hr, fonts.ui_small)),
            status_hint,
            h_col,
            body,
        );
    }

    // 元信息行：后端标签 · 工作树短名
    let wt_name = s
        .worktree
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| s.worktree.to_string_lossy().into_owned());
    let meta = format!("{} · {}", s.backend_key, wt_name);
    let inner_w = (card.w - pad * 2.0).max(20.0);
    let meta_txt = ellipsize(frame, &meta, fonts.ui_small, inner_w);
    let meta_rect = Rect::new(card.x + pad, cy + 18.0, inner_w, 15.0);
    frame.text(
        font_small,
        (meta_rect.x, fonts.ui_baseline(meta_rect, fonts.ui_small)),
        &meta_txt,
        p.text_dim,
        body,
    );

    push_hit(
        out,
        card,
        body,
        HitTarget::SelectAgentSession {
            worktree: s.worktree.clone(),
            backend_key: s.backend_key.to_owned(),
            session_id: s.id.clone(),
        },
    );
    next_y
}

#[allow(clippy::too_many_arguments)]
pub(in crate::draw) fn draw_bot_dispatch_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    body: Rect,
    y: f32,
    d: &DispatchRecord,
    out: &mut DrawOutput,
) -> f32 {
    let pad = 8.0;
    let inner_w = (body.w - pad * 2.0).max(40.0);
    let font_small = Font::ui(fonts.ui_small);
    let font_ui = Font::ui(fonts.ui);

    let mut detail_parts = Vec::new();
    if let Some(code) = d.error_code.as_deref().filter(|s| !s.trim().is_empty()) {
        detail_parts.push(format!("code: {}", code.trim()));
    }
    if let Some(retry) = d.retry_at.as_deref().filter(|s| !s.trim().is_empty()) {
        detail_parts.push(format!("retry: {}", retry.trim()));
    }
    if let Some(summary) = d.summary.as_deref().filter(|s| !s.trim().is_empty()) {
        detail_parts.push(summary.trim().to_owned());
    }
    let detail_lines: Vec<String> = if detail_parts.is_empty() {
        Vec::new()
    } else {
        let joined = detail_parts.join(" · ");
        let mut lines = wrap_lines(frame, &joined, fonts.ui_small, inner_w);
        lines.truncate(2);
        lines
    };

    let show_cancel = matches!(d.status, DispatchStatus::Queued | DispatchStatus::Running);
    let show_retry = d.status == DispatchStatus::Failed;

    let mut card_h = pad + 18.0 + 16.0;
    if !detail_lines.is_empty() {
        card_h += detail_lines.len() as f32 * 15.0 + 2.0;
    }
    if show_cancel || show_retry {
        card_h += 24.0;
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

    // 状态 badge（右对齐）
    let st_label = dispatch_status_label(d.status);
    let st_w = frame.measure(font_small, st_label) + 12.0;
    let st_rect = Rect::new(card.right() - pad - st_w, cy, st_w, 16.0);
    let st_col = match d.status {
        DispatchStatus::Queued => p.warning,
        DispatchStatus::Running => p.accent,
        DispatchStatus::Completed => p.git_added,
        DispatchStatus::Failed => p.error,
    };
    frame.rect_clipped(st_rect, RADIUS_ROW - 1.0, st_col.alpha(0.16), body);
    frame.text(
        font_small,
        (st_rect.x + 6.0, fonts.ui_baseline(st_rect, fonts.ui_small)),
        st_label,
        st_col,
        body,
    );

    // 标题行：dispatch id + 分支名（点击跳转工作树）
    let wt_name = d
        .worktree
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| d.worktree.to_string_lossy().into_owned());
    let title_raw = if d.branch.trim().is_empty() {
        format!("{} · {}", d.id, wt_name)
    } else {
        format!("{} · {}", d.id, d.branch)
    };
    let title_max_w = (st_rect.x - 6.0 - (card.x + pad)).max(20.0);
    let title_txt = ellipsize(frame, &title_raw, fonts.ui, title_max_w);
    let title_rect = Rect::new(card.x + pad, cy - 1.0, title_max_w, 18.0);
    let title_hovered = title_rect.contains(state.hover.0, state.hover.1)
        && body.contains(state.hover.0, state.hover.1);
    frame.text(
        font_ui.bold(),
        (title_rect.x, fonts.ui_baseline(title_rect, fonts.ui)),
        &title_txt,
        if title_hovered { p.accent } else { p.text },
        body,
    );
    push_hit(
        out,
        title_rect,
        body,
        HitTarget::JumpBotItemWorktree(d.worktree.clone()),
    );
    cy += 18.0;

    // 元信息行：后端 · 工作树 basename（可点击跳转工作树）
    let meta = format!("{} · {}", d.backend.name(), wt_name);
    let meta_txt = ellipsize(frame, &meta, fonts.ui_small, inner_w);
    let meta_rect = Rect::new(card.x + pad, cy, inner_w, 15.0);
    let meta_hovered = meta_rect.contains(state.hover.0, state.hover.1)
        && body.contains(state.hover.0, state.hover.1);
    frame.text(
        font_small,
        (meta_rect.x, fonts.ui_baseline(meta_rect, fonts.ui_small)),
        &meta_txt,
        if meta_hovered { p.accent } else { p.text_dim },
        body,
    );
    push_hit(
        out,
        meta_rect,
        body,
        HitTarget::JumpBotItemWorktree(d.worktree.clone()),
    );
    cy += 16.0;

    // 可选详情：error_code / retry_at / summary
    for line in &detail_lines {
        let lr = Rect::new(card.x + pad, cy, inner_w, 15.0);
        frame.text(
            font_small,
            (lr.x, fonts.ui_baseline(lr, fonts.ui_small)),
            line,
            if d.status == DispatchStatus::Failed {
                p.error
            } else {
                p.text_muted
            },
            body,
        );
        cy += 15.0;
    }
    if !detail_lines.is_empty() {
        cy += 2.0;
    }

    // 操作按钮行
    if show_cancel {
        let label = t!("ade-common-cancel");
        let bw = frame.measure(font_small, label) + 14.0;
        let btn = Rect::new(card.x + pad, cy + 4.0, bw, 20.0);
        draw_bot_panel_pill(frame, p, fonts, btn, body, label, false, false, state.hover);
        push_hit(out, btn, body, HitTarget::CancelDispatch(d.id.clone()));
    } else if show_retry {
        let label = t!("ade-common-retry");
        let bw = frame.measure(font_small, label) + 14.0;
        let btn = Rect::new(card.x + pad, cy + 4.0, bw, 20.0);
        draw_bot_panel_pill(frame, p, fonts, btn, body, label, false, true, state.hover);
        push_hit(out, btn, body, HitTarget::RetryDispatch(d.id.clone()));
    }

    next_y
}

pub(in crate::draw) fn draw_bot_panel_files_tab(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    body: Rect,
    out: &mut DrawOutput,
) -> f32 {
    let font_small = Font::ui(fonts.ui_small);

    use crate::HomeAction::*;
    let tree = state.bot_panel.tree;
    // 预览模式
    if let Some(preview) = state.bot_panel.file_preview {
        let mut y = body.y;
        let bar = Rect::new(body.x, y, body.w, 24.0);
        let back_label = t!("ade-bot-files-back");
        let bw = frame.measure(font_small, back_label) + 12.0;
        let back_btn = Rect::new(bar.x, bar.y + 1.0, bw, 20.0);
        draw_bot_panel_pill(
            frame,
            p,
            fonts,
            back_btn,
            body,
            back_label,
            false,
            false,
            state.hover,
        );
        push_hit(out, back_btn, body, HitTarget::CloseBotFilePreview);

        let mut title_max = (bar.right() - back_btn.right() - 8.0).max(20.0);
        let managed = state
            .bot_panel
            .files
            .iter()
            .any(|e| e.path == preview.path && e.managed);
        let label = if managed {
            t!("ade-bot-files-managed")
        } else {
            t!("ade-common-edit")
        };
        let btn = Rect::new(bar.right() - 68., bar.y, 68., 22.);
        draw_bot_panel_pill(frame, p, fonts, btn, body, label, false, false, state.hover);
        if !managed {
            push_hit(out, btn, body, HitTarget::HomeEditor(preview.path.clone()));
        }
        title_max = title_max.min(btn.x - back_btn.right() - 12.);
        let title_txt = ellipsize(frame, &preview.title, fonts.ui_small, title_max);
        frame.text(
            font_small.bold(),
            (
                back_btn.right() + 6.0,
                fonts.ui_baseline(bar, fonts.ui_small),
            ),
            &title_txt,
            p.text,
            body,
        );
        y = bar.bottom() + 6.0;

        let text_clip = Rect::new(body.x, y, body.w, (body.bottom() - y).max(0.0));
        let line_h = 16.0;
        let max_w = (text_clip.w - 12.0).max(40.0);
        let mono = Font::mono(fonts.code);
        let mut cy = text_clip.y - state.bot_panel.scroll;
        let start_cy = cy;

        let box_rect = Rect::new(text_clip.x, text_clip.y, text_clip.w, text_clip.h);
        frame.rect_clipped(box_rect, RADIUS_ROW, p.group_bg, text_clip);

        for raw_line in preview.content.lines() {
            let wrapped = wrap_lines(frame, raw_line, fonts.code, max_w);
            if wrapped.is_empty() {
                cy += line_h;
                continue;
            }
            for line in wrapped {
                if cy + line_h >= text_clip.y - 16.0 && cy <= text_clip.bottom() + 16.0 {
                    let lr = Rect::new(text_clip.x + 6.0, cy, max_w, line_h);
                    frame.text(
                        mono,
                        (lr.x, fonts.ui_baseline(lr, fonts.code)),
                        &line,
                        p.text,
                        text_clip,
                    );
                }
                cy += line_h;
            }
        }
        if preview.truncated {
            cy += 6.0;
            let lr = Rect::new(text_clip.x + 6.0, cy, max_w, line_h);
            frame.text(
                font_small.bold(),
                (lr.x, fonts.ui_baseline(lr, fonts.ui_small)),
                t!("ade-bot-files-truncated"),
                p.accent,
                text_clip,
            );
            cy += line_h;
        }
        let header_h = text_clip.y - body.y;
        return header_h + (cy - start_cy + 12.0).max(0.0);
    }

    // 列表模式
    let mut y = body.y - state.bot_panel.scroll;
    let start_y = y;

    if let Some(bot_id) = state.bot_panel.active_bot_id {
        let mut x = body.x;
        for (label, target) in [
            (t!("ade-bot-files-add-file"), HitTarget::HomeEdit(File, tree.root.clone())),
            (t!("ade-bot-files-add-folder"), HitTarget::HomeEdit(Folder, tree.root.clone())),
            (t!("ade-common-refresh"), HitTarget::HomeRefresh),
            (t!("ade-bot-files-open-folder"), HitTarget::OpenBotFolder(bot_id.to_owned())),
        ] {
            let w = frame.measure(font_small, label) + 12.;
            if x + w > body.right() {
                x = body.x;
                y += 26.;
            }
            let btn = Rect::new(x, y, w, 22.);
            draw_bot_panel_pill(frame, p, fonts, btn, body, label, false, false, state.hover);
            push_hit(out, btn, body, target);
            x += w + 4.;
        }
        y += 30.;
    }
    if let Some((action, path, field)) = &tree.edit {
        let rel = path.strip_prefix(&tree.root).unwrap_or(path);
        let label = format!("{}  /{}", action.label(), rel.display());
        let line = Rect::new(body.x, y, body.w, 22.);
        frame.text(
            font_small.bold(),
            (line.x, fonts.ui_baseline(line, fonts.ui_small)),
            &label,
            p.text,
            body,
        );
        y += 24.;
        if *action != Delete {
            let input = Rect::new(body.x, y, body.w, 28.);
            draw_text_field_single(
                frame,
                p,
                fonts,
                input,
                field,
                t!("ade-bot-files-name-placeholder"),
                state.focus == FocusTarget::HomeName,
                state.ime_preedit,
                body,
            );
            push_hit(out, input, body, HitTarget::HomeInput);
            y += 32.;
        }
        for (dx, label, target) in [
            (0., t!("ade-common-cancel"), HitTarget::HomeCancel),
            (78., action.label(), HitTarget::HomeApply),
        ] {
            let btn = Rect::new(body.x + dx, y, 74., 22.);
            draw_bot_panel_pill(frame, p, fonts, btn, body, label, false, false, state.hover);
            push_hit(out, btn, body, target);
        }
        y += 30.;
    }
    if state.bot_panel.files.is_empty() {
        let empty = Rect::new(body.x, y, body.w, 34.0);
        frame.rect_clipped(empty, RADIUS_ROW, p.group_bg, body);
        frame.text(
            font_small,
            (empty.x + 10.0, fonts.ui_baseline(empty, fonts.ui_small)),
            t!("ade-bot-files-empty"),
            p.text_dim,
            body,
        );
        return (empty.bottom() - start_y + 8.0).max(0.0);
    }

    for (title, group) in [
        (t!("ade-bot-files-group-core"), crate::BotHomeFileGroup::Core),
        (t!("ade-bot-files-group-memory"), crate::BotHomeFileGroup::Memory),
        (t!("ade-bot-files-group-skill"), crate::BotHomeFileGroup::Skill),
        (t!("ade-bot-files-group-other"), crate::BotHomeFileGroup::Other),
    ] {
        let entries: Vec<&crate::BotHomeFileEntry> = state
            .bot_panel
            .files
            .iter()
            .filter(|e| e.group == group)
            .collect();
        if entries.is_empty() {
            continue;
        }
        y = draw_bot_panel_section_header(frame, p, fonts, body, y, title, entries.len());
        for entry in entries {
            let row = Rect::new(body.x, y, body.w, 26.0);
            let hovered = row.contains(state.hover.0, state.hover.1)
                && body.contains(state.hover.0, state.hover.1);
            frame.rect_clipped(
                row,
                RADIUS_ROW,
                if hovered { p.hover } else { p.group_bg },
                body,
            );
            push_hit(out, row, body, HitTarget::OpenBotFile(entry.path.clone()));
            let mut right = row.right() - 4.;
            if hovered && !entry.managed {
                for (action, label) in [
                    (Delete, t!("ade-common-delete")),
                    (Rename, t!("ade-common-rename-short")),
                    (Folder, t!("ade-bot-files-add-folder-compact")),
                    (File, t!("ade-bot-files-add-file-compact")),
                ] {
                    if !entry.directory && matches!(action, Folder | File) {
                        continue;
                    }
                    let w = frame.measure(font_small, label) + 8.;
                    right -= w;
                    let btn = Rect::new(right, y + 2., w, 22.);
                    draw_bot_panel_pill(
                        frame,
                        p,
                        fonts,
                        btn,
                        body,
                        label,
                        false,
                        false,
                        state.hover,
                    );
                    push_hit(
                        out,
                        btn,
                        body,
                        HitTarget::HomeEdit(action, entry.path.clone()),
                    );
                }
            }
            let x = row.x + 8. + (entry.depth.min(6) as f32) * 12.;
            let prefix = if entry.expanded {
                "▾ "
            } else if entry.directory {
                "▸ "
            } else {
                ""
            };
            let suffix = if entry.managed {
                format!(" · {}", t!("ade-bot-files-managed-short"))
            } else {
                String::new()
            };
            let label = ellipsize(
                frame,
                &format!("{prefix}{}{suffix}", entry.title),
                fonts.ui_small,
                (right - x - 4.).max(0.),
            );
            frame.text(
                font_small,
                (x, fonts.ui_baseline(row, fonts.ui_small)),
                &label,
                if hovered { p.text } else { p.text_muted },
                body,
            );
            y = row.bottom() + 4.0;
        }
        y += 6.0;
    }

    (y - start_y).max(0.0)
}
