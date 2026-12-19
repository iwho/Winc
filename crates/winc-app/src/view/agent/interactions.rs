//! Approval and elicitation interactions inside the Agent transcript area.

use super::*;

pub(super) fn draw_approval(app: &App, frame: &mut Frame<'_>, panel: &mut Panel, area: Rect) {
    let Some(approval) = panel.approval() else {
        return;
    };
    let (id, kind, reviewable) = (approval.id, approval.kind, approval.reviewable);
    // 刚点过复制时，复制按钮短暂显示「✓ 已复制」，按钮相应加宽一点。
    let copied = panel
        .copied_target(std::time::Instant::now())
        .is_some_and(|target| matches!(target, CopiedTarget::Approval));
    let head = Rect::new(area.x, area.y, area.w, TAB_HEIGHT);
    let decisions = approval.decisions.clone();
    let decision_row = Rect::new(area.x, head.bottom(), area.w, BUTTON_SMALL);
    let copy = Rect::new(
        area.x,
        decision_row.bottom() + BUTTON_GAP,
        if copied { 78.0 } else { 65.0 },
        BUTTON_SMALL,
    );
    let top = copy.bottom() + SIDEBAR_LIST_GAP;
    let viewport = Rect::new(area.x, top, area.w, (area.bottom() - top).max(0.0));
    let command_approval = approval
        .command
        .as_ref()
        .filter(|_| kind == ApprovalKind::Command)
        .filter(|cmd| {
            cmd.command.is_some()
                || cmd.cwd.is_some()
                || cmd.reason.is_some()
                || cmd.network.is_some()
                || cmd.permissions.is_some()
        })
        .cloned();
    let file_approval = (kind == ApprovalKind::Files).then(|| {
        let (root, reason, files) = diff::parse_file_approval(&approval.details);
        let diff_body = (!files.is_empty()).then(|| diff::layout_files(frame, app, files));
        (root, reason, diff_body)
    });
    let has_structured_files = file_approval
        .as_ref()
        .is_some_and(|(_, _, diff_body)| diff_body.is_some());
    let raw_lines = if command_approval.is_none() && !has_structured_files {
        wrap_lines(
            frame,
            app,
            &approval.details,
            viewport.w - 12.0,
            AgentFont::Ui,
        )
    } else {
        Vec::new()
    };
    let mut cmd_box: Option<(f32, f32, Vec<command::StyledLine>, Option<String>)> = None;
    let mut sections: Vec<(String, Color, AgentFont, Vec<Line>)> = Vec::new();
    let mut structured_h = 0.0f32;
    if let Some(cmd) = command_approval.as_ref() {
        let p = app.palette.clone();
        let inner_w = (viewport.w - 6.0).max(40.0);
        let font_size = command::command_font_size(app);
        let line_h = command::command_line_height(font_size);
        let prompt_w = frame
            .measure_compat(AgentFont::Mono, font_size, "$ ")
            .ceil();
        if let Some(command_text) = &cmd.command {
            let highlighted = command::highlight_shell_lines(
                frame,
                app,
                command_text,
                (inner_w - 16.0 - prompt_w).max(font_size),
                font_size,
            );
            let h = 12.0 + highlighted.len().max(1) as f32 * line_h;
            structured_h += h + 8.0;
            cmd_box = Some((prompt_w, h, highlighted, cmd.kind.clone()));
        }
        let entries = [
            (
                t!("agent-approval-cwd"),
                cmd.cwd.as_deref(),
                AgentFont::Mono,
                false,
            ),
            (
                t!("agent-approval-reason"),
                cmd.reason.as_deref(),
                AgentFont::Ui,
                false,
            ),
            (
                t!("agent-approval-network"),
                cmd.network.as_deref(),
                AgentFont::Mono,
                true,
            ),
            (
                t!("agent-approval-permissions"),
                cmd.permissions.as_deref(),
                AgentFont::Mono,
                true,
            ),
        ];
        for (label, value, font_kind, warn) in entries {
            let Some(value) = value.filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            let wrapped = wrap_lines(frame, app, value, inner_w - 6.0, font_kind);
            structured_h += ROW + wrapped.len() as f32 * ROW + 6.0;
            sections.push((
                label.to_owned(),
                if warn { p.warning } else { p.text_muted },
                font_kind,
                wrapped,
            ));
        }
    }
    let title = match kind {
        ApprovalKind::Command => t!("agent-approve-command"),
        ApprovalKind::Files => t!("agent-approve-files"),
        ApprovalKind::Permissions => t!("agent-approve-permissions"),
    };
    {
        let mut actions = Actions {
            app,
            frame,
            hits: &mut panel.hits,
        };
        let width =
            ((decision_row.w + BUTTON_GAP) / decisions.len().max(1) as f32 - BUTTON_GAP).min(122.0);
        for (index, decision) in decisions.into_iter().enumerate() {
            let (label, grant) = match decision {
                ApprovalDecision::Accept => (t!("agent-approve"), true),
                ApprovalDecision::AcceptForSession => (t!("agent-approve-session"), true),
                ApprovalDecision::Decline => (t!("agent-deny"), false),
                ApprovalDecision::Cancel => (t!("agent-cancel-turn"), false),
            };
            let button = Rect::new(
                decision_row.x + index as f32 * (width + BUTTON_GAP),
                decision_row.y,
                width,
                decision_row.h,
            );
            actions.button(
                button,
                label,
                Hit::Decide(id, decision),
                decision == ApprovalDecision::Accept,
                !grant || reviewable,
            );
        }
        let label = if copied {
            format!("✓  {}", t!("agent-copied"))
        } else {
            t!("agent-copy").to_owned()
        };
        actions.button(copy, &label, Hit::CopyApproval, copied, true);
    }
    ui_text(frame, app, head.x, head, title, app.palette.warning, head);
    panel.viewport = viewport;
    let mut file_sections: Vec<(String, Vec<Line>)> = Vec::new();
    let mut file_diff_body: Option<diff::DiffBody> = None;
    let mut file_structured_h = 0.0f32;
    if let Some((root, reason, Some(diff_body))) = file_approval {
        let inner_w = (viewport.w - 6.0).max(40.0);
        for (label, value, font_kind) in [
            (t!("agent-approval-cwd"), root, AgentFont::Mono),
            (t!("agent-approval-reason"), reason, AgentFont::Ui),
        ] {
            if value.is_empty() {
                continue;
            }
            let wrapped = wrap_lines(frame, app, &value, inner_w - 6.0, font_kind);
            file_structured_h += ROW + wrapped.len() as f32 * ROW + 6.0;
            file_sections.push((label.to_owned(), wrapped));
        }
        file_structured_h += diff_body.height;
        file_diff_body = Some(diff_body);
    }
    let content_h = if command_approval.is_some() {
        structured_h
    } else if file_diff_body.is_some() {
        file_structured_h
    } else {
        raw_lines.len() as f32 * ROW
    };
    panel.max_scroll = (content_h - viewport.h).max(0.0);
    if panel.max_scroll > 0.0 {
        let hint = Rect::new(
            copy.right() + 6.0,
            copy.y,
            (area.right() - copy.right() - 6.0).max(0.0),
            copy.h,
        );
        ui_text(
            frame,
            app,
            hint.x,
            hint,
            t!("agent-approval-details"),
            app.palette.text_muted,
            hint,
        );
    }
    panel.scroll = panel.scroll.min(panel.max_scroll);
    if command_approval.is_some() {
        let p = app.palette.clone();
        let x = viewport.x + 3.0;
        let box_w = (viewport.w - 6.0).max(40.0);
        let mut cur_y = viewport.y - panel.scroll;
        if let Some((prompt_w, h, highlighted, exec_kind)) = cmd_box {
            let box_rect = Rect::new(x, cur_y, box_w, h);
            surface(
                frame,
                box_rect,
                p.editor_bg,
                p.border.alpha(0.65),
                5.0,
                viewport,
            );
            let font_size = command::command_font_size(app);
            let line_h = command::command_line_height(font_size);
            let metrics = frame.metrics_compat(AgentFont::Mono, font_size);
            if let Some(kind_badge) = exec_kind.filter(|k| !k.is_empty()) {
                let badge_w = frame
                    .measure_compat(AgentFont::Ui, app.fonts.ui_small, &kind_badge)
                    .ceil()
                    + 8.0;
                if badge_w + 16.0 < box_w {
                    let badge =
                        Rect::new(box_rect.right() - badge_w - 6.0, cur_y + 4.0, badge_w, 16.0);
                    frame.rect_clipped_compat(badge, p.text.alpha(0.07), RADIUS_ROW, viewport);
                    ui_text_small(
                        frame,
                        app,
                        badge.x + 4.0,
                        badge,
                        &kind_badge,
                        p.text_muted,
                        viewport,
                    );
                }
            }
            for (i, line) in highlighted.iter().enumerate() {
                let ly = cur_y + 6.0 + i as f32 * line_h;
                if ly >= viewport.bottom() || ly + line_h <= viewport.y {
                    continue;
                }
                let baseline =
                    ly + (line_h - metrics.ascent - metrics.descent) / 2.0 + metrics.ascent;
                if i == 0 {
                    frame.text(
                        command::mono_font(font_size, false),
                        (x + 8.0, baseline),
                        "$ ",
                        p.text_dim,
                        viewport,
                    );
                }
                let mut pen = x + 8.0 + prompt_w;
                for run in &line.runs {
                    frame.text(
                        command::mono_font(font_size, run.bold),
                        (pen, baseline),
                        &run.text,
                        run.color,
                        viewport,
                    );
                    pen += run.width;
                }
            }
            cur_y += h + 8.0;
        }
        for (label, label_color, _font_kind, lines) in sections {
            let head_rect = Rect::new(x, cur_y, box_w, ROW);
            ui_text_small(frame, app, x, head_rect, &label, label_color, viewport);
            cur_y += ROW;
            paint_lines(frame, app, &lines, x + 2.0, cur_y, viewport);
            cur_y += lines.len() as f32 * ROW + 6.0;
        }
    } else if let Some(diff_body) = file_diff_body.as_ref() {
        let x = viewport.x + 3.0;
        let box_w = (viewport.w - 6.0).max(40.0);
        let mut cur_y = viewport.y - panel.scroll;
        for (label, lines) in file_sections {
            let head_rect = Rect::new(x, cur_y, box_w, ROW);
            ui_text_small(
                frame,
                app,
                x,
                head_rect,
                &label,
                app.palette.text_muted,
                viewport,
            );
            cur_y += ROW;
            paint_lines(frame, app, &lines, x + 2.0, cur_y, viewport);
            cur_y += lines.len() as f32 * ROW + 6.0;
        }
        diff::draw_files(frame, app, diff_body, x, cur_y, box_w, viewport);
    } else {
        paint_lines(
            frame,
            app,
            &raw_lines,
            viewport.x + 3.0,
            viewport.y - panel.scroll,
            viewport,
        );
    }
}

pub(super) fn draw_elicitation(
    app: &mut App,
    frame: &mut Frame<'_>,
    panel: &mut Panel,
    area: Rect,
) {
    let Some(can_submit) = panel.elicitation().map(|draft| draft.can_submit()) else {
        return;
    };
    let p = app.palette.clone();
    let head = Rect::new(area.x, area.y, area.w, TAB_HEIGHT);
    let action_row = Rect::new(area.x, head.bottom(), area.w, BUTTON_SMALL);
    let top = action_row.bottom() + SIDEBAR_GAP;
    let viewport = Rect::new(area.x, top, area.w, (area.bottom() - top).max(0.0));
    ui_text(
        frame,
        app,
        head.x,
        head,
        t!("agent-question-title"),
        p.accent,
        head,
    );
    {
        let mut actions = Actions {
            app,
            frame,
            hits: &mut panel.hits,
        };
        let specs = [
            (
                t!("agent-question-submit"),
                Hit::ElicitSubmit,
                true,
                can_submit,
            ),
            (
                t!("agent-question-decline"),
                Hit::ElicitDecline,
                false,
                true,
            ),
            (t!("agent-question-cancel"), Hit::ElicitCancel, false, true),
        ];
        let width = ((action_row.w + BUTTON_GAP) / specs.len() as f32 - BUTTON_GAP).min(110.0);
        for (index, (label, hit, emphasized, enabled)) in specs.into_iter().enumerate() {
            let button = Rect::new(
                action_row.x + index as f32 * (width + BUTTON_GAP),
                action_row.y,
                width,
                action_row.h,
            );
            actions.button(button, label, hit, emphasized, enabled);
        }
    }
    panel.viewport = viewport;
    if viewport.h <= 0.0 || viewport.w <= 0.0 {
        panel.max_scroll = 0.0;
        return;
    }

    let width = (viewport.w - 8.0).max(4.0);
    let mut hits = std::mem::take(&mut panel.hits);
    let scroll = panel.scroll;
    let (mx, my) = app.mouse();
    let app_focused = app.focus == Focus::Agent;
    let mut ime_cursor = None;

    let mut y = viewport.y - scroll;
    let start_y = y;

    if let Some(draft) = panel.elicitation_mut() {
        let message = draft.request.message.trim();
        let show_message = !message.is_empty()
            && !(draft.request.fields.len() == 1
                && draft.request.fields[0].title.trim() == message);
        if show_message {
            for line in wrap_text(message, width, |text| {
                frame.measure_compat(AgentFont::Ui, app.fonts.ui_small, text)
            }) {
                let row = Rect::new(viewport.x, y, width, ROW);
                if row.bottom() > viewport.y && row.y < viewport.bottom() {
                    ui_text_small(
                        frame,
                        app,
                        row.x,
                        row,
                        line,
                        p.text_muted,
                        row.intersect(viewport),
                    );
                }
                y += ROW;
            }
            y += SIDEBAR_LIST_GAP;
        }

        let field_count = draft.request.fields.len();
        for field_index in 0..field_count {
            let title = if draft.request.fields[field_index].required {
                format!("{} *", draft.request.fields[field_index].title)
            } else {
                draft.request.fields[field_index].title.clone()
            };
            let description = draft.request.fields[field_index].description.clone();
            let is_text = matches!(
                draft.request.fields[field_index].kind,
                ElicitationFieldKind::Text | ElicitationFieldKind::Number { .. }
            );
            for line in wrap_text(&title, width, |text| {
                frame.measure_compat(AgentFont::Ui, app.fonts.ui, text)
            }) {
                let row = Rect::new(viewport.x, y, width, ROW);
                if row.bottom() > viewport.y && row.y < viewport.bottom() {
                    ui_text(
                        frame,
                        app,
                        row.x,
                        row,
                        line,
                        p.text,
                        row.intersect(viewport),
                    );
                }
                y += ROW;
            }
            if !description.is_empty() && !is_text {
                for line in wrap_text(&description, width, |text| {
                    frame.measure_compat(AgentFont::Ui, app.fonts.ui_small, text)
                }) {
                    let row = Rect::new(viewport.x, y, width, ROW - 2.0);
                    if row.bottom() > viewport.y && row.y < viewport.bottom() {
                        ui_text_small(
                            frame,
                            app,
                            row.x,
                            row,
                            line,
                            p.text_muted,
                            row.intersect(viewport),
                        );
                    }
                    y += ROW - 2.0;
                }
            }
            y += SIDEBAR_LIST_GAP;

            match draft.request.fields[field_index].kind.clone() {
                ElicitationFieldKind::SingleSelect(options) => {
                    for option in &options {
                        let selected =
                            draft.single[field_index].as_deref() == Some(option.value.as_str());
                        let text_w = (width - 34.0).max(4.0);
                        let label_lines: Vec<String> = wrap_text(&option.label, text_w, |t| {
                            frame.measure_compat(AgentFont::Ui, app.fonts.ui, t)
                        })
                        .into_iter()
                        .map(str::to_owned)
                        .collect();
                        let desc_lines: Vec<String> = if option.description.is_empty() {
                            Vec::new()
                        } else {
                            wrap_text(&option.description, text_w, |t| {
                                frame.measure_compat(AgentFont::Ui, app.fonts.ui_small, t)
                            })
                            .into_iter()
                            .map(str::to_owned)
                            .collect()
                        };
                        let h = (label_lines.len().max(1) as f32 * ROW
                            + desc_lines.len() as f32 * (ROW - 2.0)
                            + 10.0)
                            .max(TREE_ROW + 4.0);
                        let card = Rect::new(viewport.x, y, width, h);
                        let hit = card.intersect(viewport);
                        if hit.h > 0.0 && hit.w > 0.0 {
                            let hovered = app.cursor_inside() && hit.contains(mx, my);
                            let fill = if selected {
                                p.selected
                            } else if hovered {
                                p.hover
                            } else {
                                p.group_bg
                            };
                            let edge = if selected { p.accent } else { p.border };
                            surface(frame, card, fill, edge, RADIUS_ROW + 2.0, viewport);
                            let dot_y = card.y + 5.0 + ROW * 0.5;
                            let outer = Rect::new(card.x + 10.0, dot_y - 5.0, 10.0, 10.0);
                            frame.rect_clipped_compat(
                                outer,
                                if selected { p.accent } else { p.border },
                                5.0,
                                viewport,
                            );
                            frame.rect_clipped_compat(
                                outer.inset(1.5, 1.5),
                                if selected { p.accent } else { fill },
                                3.5,
                                viewport,
                            );
                            if selected {
                                frame.rect_clipped_compat(
                                    outer.inset(3.0, 3.0),
                                    p.editor_bg,
                                    2.0,
                                    viewport,
                                );
                            }
                            let mut ty = card.y + 5.0;
                            for line in &label_lines {
                                let r = Rect::new(card.x + 26.0, ty, text_w, ROW);
                                ui_text(frame, app, r.x, r, line, p.text, hit);
                                ty += ROW;
                            }
                            for line in &desc_lines {
                                let r = Rect::new(card.x + 26.0, ty, text_w, ROW - 2.0);
                                ui_text_small(frame, app, r.x, r, line, p.text_muted, hit);
                                ty += ROW - 2.0;
                            }
                            hits.push((hit, Hit::ElicitSelect(field_index, option.value.clone())));
                        }
                        y += h + SIDEBAR_LIST_GAP;
                    }
                }
                ElicitationFieldKind::MultiSelect(options) => {
                    for option in &options {
                        let selected = draft.multi[field_index].iter().any(|v| v == &option.value);
                        let text_w = (width - 34.0).max(4.0);
                        let label_lines: Vec<String> = wrap_text(&option.label, text_w, |t| {
                            frame.measure_compat(AgentFont::Ui, app.fonts.ui, t)
                        })
                        .into_iter()
                        .map(str::to_owned)
                        .collect();
                        let desc_lines: Vec<String> = if option.description.is_empty() {
                            Vec::new()
                        } else {
                            wrap_text(&option.description, text_w, |t| {
                                frame.measure_compat(AgentFont::Ui, app.fonts.ui_small, t)
                            })
                            .into_iter()
                            .map(str::to_owned)
                            .collect()
                        };
                        let h = (label_lines.len().max(1) as f32 * ROW
                            + desc_lines.len() as f32 * (ROW - 2.0)
                            + 10.0)
                            .max(TREE_ROW + 4.0);
                        let card = Rect::new(viewport.x, y, width, h);
                        let hit = card.intersect(viewport);
                        if hit.h > 0.0 && hit.w > 0.0 {
                            let hovered = app.cursor_inside() && hit.contains(mx, my);
                            let fill = if selected {
                                p.selected
                            } else if hovered {
                                p.hover
                            } else {
                                p.group_bg
                            };
                            let edge = if selected { p.accent } else { p.border };
                            surface(frame, card, fill, edge, RADIUS_ROW + 2.0, viewport);
                            let box_y = card.y + 5.0 + ROW * 0.5 - 5.5;
                            let check = Rect::new(card.x + 10.0, box_y, 11.0, 11.0);
                            surface(
                                frame,
                                check,
                                if selected { p.accent } else { fill },
                                if selected { p.accent } else { p.border },
                                2.5,
                                viewport,
                            );
                            if selected {
                                ui_text_small(
                                    frame,
                                    app,
                                    check.x + 1.5,
                                    check,
                                    "✓",
                                    p.editor_bg,
                                    hit,
                                );
                            }
                            let mut ty = card.y + 5.0;
                            for line in &label_lines {
                                let r = Rect::new(card.x + 26.0, ty, text_w, ROW);
                                ui_text(frame, app, r.x, r, line, p.text, hit);
                                ty += ROW;
                            }
                            for line in &desc_lines {
                                let r = Rect::new(card.x + 26.0, ty, text_w, ROW - 2.0);
                                ui_text_small(frame, app, r.x, r, line, p.text_muted, hit);
                                ty += ROW - 2.0;
                            }
                            hits.push((hit, Hit::ElicitToggle(field_index, option.value.clone())));
                        }
                        y += h + SIDEBAR_LIST_GAP;
                    }
                }
                ElicitationFieldKind::Boolean => {
                    let selected = draft.bools[field_index];
                    let card = Rect::new(viewport.x, y, width, TREE_ROW + 6.0);
                    let hit = card.intersect(viewport);
                    if hit.h > 0.0 && hit.w > 0.0 {
                        let hovered = app.cursor_inside() && hit.contains(mx, my);
                        let fill = if selected {
                            p.selected
                        } else if hovered {
                            p.hover
                        } else {
                            p.group_bg
                        };
                        let edge = if selected { p.accent } else { p.border };
                        surface(frame, card, fill, edge, RADIUS_ROW + 2.0, viewport);
                        let label = if selected {
                            format!("✓  {}", t!("agent-question-yes"))
                        } else {
                            t!("agent-question-no").to_owned()
                        };
                        ui_text(frame, app, card.x + 10.0, card, &label, p.text, hit);
                        hits.push((hit, Hit::ElicitBool(field_index)));
                    }
                    y += card.h + SIDEBAR_LIST_GAP;
                }
                ElicitationFieldKind::Text | ElicitationFieldKind::Number { .. } => {
                    let box_rect = Rect::new(viewport.x, y, width, TREE_ROW + 8.0);
                    let hit = box_rect.intersect(viewport);
                    let field_focused = app_focused && draft.focused_field == Some(field_index);
                    if hit.h > 0.0 && hit.w > 0.0 {
                        surface(
                            frame,
                            box_rect,
                            p.group_bg,
                            if field_focused {
                                p.accent.alpha(0.75)
                            } else {
                                p.border
                            },
                            RADIUS_ROW + 2.0,
                            viewport,
                        );
                        let inner = box_rect.inset(8.0, 2.0).intersect(viewport);
                        let placeholder = if description.is_empty() {
                            t!("agent-question-placeholder")
                        } else {
                            description.as_str()
                        };
                        if let Some(cursor) = draw_bar_field(
                            app,
                            frame,
                            inner,
                            &mut draft.texts[field_index],
                            placeholder,
                            field_focused,
                        ) {
                            ime_cursor = Some(cursor);
                        }
                        hits.push((hit, Hit::ElicitFocusField(field_index)));
                    } else {
                        draft.texts[field_index].view.area = Rect::default();
                    }
                    y += box_rect.h + SIDEBAR_LIST_GAP;
                }
            }
            y += SIDEBAR_GAP;
        }
    }

    let content_h = (y - start_y).max(0.0);
    panel.max_scroll = (content_h - viewport.h).max(0.0);
    panel.scroll = panel.scroll.min(panel.max_scroll);
    if content_h > viewport.h {
        let opacity = panel.scrollbar_opacity(app.animations_on());
        if opacity > 0.005 {
            let thumb = (viewport.h * viewport.h / content_h)
                .max(18.0)
                .min(viewport.h);
            let fraction = if panel.max_scroll > 0.0 {
                (panel.scroll / panel.max_scroll).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let thumb_y = viewport.y + (viewport.h - thumb) * fraction;
            frame.rect_clipped_compat(
                Rect::new(viewport.right() - 4.0, thumb_y, 3.0, thumb),
                p.border.alpha(p.border.a * opacity),
                2.0,
                viewport,
            );
        }
    } else {
        panel.hide_scrollbar();
    }
    panel.hits = hits;
    if let Some(cursor) = ime_cursor {
        app.ime.cursor = Some(cursor);
    }
}
