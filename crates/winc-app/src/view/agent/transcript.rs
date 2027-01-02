//! Agent transcript and process-card rendering.

use std::collections::HashMap;

use super::*;

/// 卡片正文的绘制范围：与排版宽度一致，扣除左右内边距。
fn card_content_rect(block: Rect, kind: ItemKind) -> Rect {
    let pad_x = card_pad_x(kind);
    Rect::new(
        block.x + pad_x,
        block.y,
        (block.w - 2.0 * pad_x).max(0.0),
        block.h,
    )
}

fn forward_only_follow(
    previous: (usize, f32),
    target: (usize, f32),
    enabled: bool,
) -> ((usize, f32), bool) {
    if enabled && (previous.0 > target.0 || previous.0 == target.0 && previous.1 > target.1) {
        (previous, true)
    } else {
        (target, false)
    }
}

pub(super) fn draw_chat(app: &App, frame: &mut Frame<'_>, panel: &mut Panel, area: Rect) {
    let width = (area.w - 9.0).max(4.0);
    panel.viewport = area;
    let turn_running = panel
        .current()
        .is_some_and(|session| session.running.is_some());
    let older = panel.older();
    let trimmed = panel.history_trimmed();
    let backend = panel.backend;
    let follow_up = panel.in_follow_up();
    let workspace_root = panel
        .selected_worktree
        .clone()
        .or_else(|| panel.workspace_root.clone())
        .or_else(|| panel.root.clone());
    let mut command_scroll_hits = std::mem::take(&mut panel.command_scroll_hits);
    command_scroll_hits.clear();
    let mut tool_scroll_hits = std::mem::take(&mut panel.tool_scroll_hits);
    tool_scroll_hits.clear();
    let markdown_images = std::mem::take(&mut panel.markdown_images);
    let mut pending_markdown_images = std::mem::take(&mut panel.pending_markdown_images);
    let find_query = panel.find_query.clone();
    let mut hits = std::mem::take(&mut panel.hits);
    let mut text = SelectionPaint {
        hits: std::mem::take(&mut panel.text_hits),
        table_hits: std::mem::take(&mut panel.table_hits),
        selection: panel.selection,
        card: 0,
        ranges: None,
    };
    let scrollbar_opacity = panel.scrollbar_opacity(app.animations_on());
    let mut hide_scrollbar = false;
    // 复制成功后的 ✓ 状态只在面板上保留一小段时间，读取一次供各个按钮使用。
    let copied = panel.copied_target(std::time::Instant::now()).cloned();
    if let Some(chat) = panel.transcript().filter(|chat| !chat.cards.is_empty()) {
        chat.layout_processes(
            app.config.agent_expand_process.unwrap_or(true),
            app.animations_on(),
        );
        chat.layout_execution_groups(workspace_root.as_deref());
        let mut laid_min = chat.cards.len();
        let mut laid_max = 0usize;
        let same_layout = chat.follow_layout == Some((width, area.h));
        let same_width = chat
            .follow_layout
            .is_some_and(|(w, _)| (w - width).abs() <= 0.5);
        let process_state = chat.active_turn_process_state();
        let mut reading_answer_fade: Option<(usize, f32)> = None;
        let active_turn_key = chat.cards.back().map(|card| card.turn.clone());
        match (process_state, active_turn_key.as_ref()) {
            (crate::app::agent::ActiveTurnProcess::InProcess { .. }, Some(turn))
                if chat
                    .reading_anchor
                    .as_ref()
                    .is_some_and(|(anchored_turn, _)| anchored_turn == turn) =>
            {
                chat.clear_reading_mode();
                if chat.reading_seen_turn.as_ref() == Some(turn) {
                    chat.reading_seen_turn = None;
                }
            }
            (
                crate::app::agent::ActiveTurnProcess::FinalAnswer {
                    leader,
                    user_expanded,
                    ..
                },
                Some(turn),
            ) if chat.anchor.is_none()
                && !user_expanded
                && chat.reading_seen_turn.as_ref() != Some(turn) =>
            {
                let from_offset = if app.animations_on()
                    && same_layout
                    && let Some((prev_ordinal, prev_offset)) = chat.follow_pos
                    && prev_ordinal >= chat.first
                    && prev_ordinal - chat.first < chat.cards.len()
                {
                    let prev_first = prev_ordinal - chat.first;
                    let prev_offset = prev_offset.min(chat.cards[prev_first].display_height());
                    let lo = leader.min(prev_first);
                    let hi = leader.max(prev_first);
                    for index in lo..=hi {
                        let (height, laid) = {
                            let card = &mut chat.cards[index];
                            if !card.process_hidden
                                && !card.in_tool_box
                                && card.tool_box_head.is_none()
                            {
                                layout_card(frame, app, card, width);
                                (card.display_height(), true)
                            } else {
                                (card.display_height(), false)
                            }
                        };
                        if laid {
                            laid_min = laid_min.min(index);
                            laid_max = laid_max.max(index + 1);
                        }
                        chat.heights.set(index, height);
                    }
                    Some(follow_distance(
                        &chat.cards,
                        (leader, 0.0),
                        (prev_first, prev_offset),
                    ))
                } else {
                    None
                };
                chat.reading_seen_turn = Some(turn.clone());
                chat.reading_anchor = Some((turn.clone(), chat.first + leader));
                chat.reading_from_offset = from_offset.filter(|offset| offset.abs() > 0.5);
                if chat.reading_from_offset.is_some()
                    && chat.cards[leader].process_collapse.is_none()
                {
                    chat.start_reading_glide();
                } else {
                    chat.reading_glide = None;
                }
                chat.follow_animating = false;
                chat.follow_smooth = false;
                chat.follow_stepping = false;
                chat.follow_step_wait_since = None;
                chat.follow_step_wait_lag = 0.0;
                chat.follow_last_tick = None;
            }
            _ => {}
        }
        let reading_leader = chat.reading_anchor.as_ref().and_then(|(_, ordinal)| {
            let index = ordinal.checked_sub(chat.first)?;
            (index < chat.cards.len()).then_some(index)
        });
        if chat.reading_anchor.is_some() && reading_leader.is_none() {
            chat.clear_reading_mode();
        }
        let (first, offset) = if let Some((ordinal, offset)) = chat.anchor {
            chat.reset_follow_state();
            chat.reading_animating = false;
            chat.follow_layout = Some((width, area.h));
            let mut first = ordinal.saturating_sub(chat.first).min(chat.cards.len() - 1);
            while first > 0 && chat.cards[first].display_height() <= 0.0 {
                first -= 1;
            }
            let (first_height, laid_first) = {
                let card = &mut chat.cards[first];
                if !card.process_hidden && !card.in_tool_box && card.tool_box_head.is_none() {
                    layout_card(frame, app, card, width);
                    (card.display_height(), true)
                } else {
                    (card.display_height(), false)
                }
            };
            if laid_first {
                laid_min = laid_min.min(first);
                laid_max = laid_max.max(first + 1);
            }
            chat.heights.set(first, first_height);
            let offset = if ordinal != chat.first + first {
                0.0
            } else {
                offset.min((first_height - 1.0).max(0.0))
            };
            chat.anchor = Some((chat.first + first, offset));
            (first, offset)
        } else if let Some(leader) = reading_leader {
            chat.follow_layout = Some((width, area.h));
            chat.follow_animating = false;
            chat.follow_smooth = false;
            chat.follow_stepping = false;
            chat.follow_step_wait_since = None;
            chat.follow_step_wait_lag = 0.0;
            chat.follow_last_tick = None;
            let transition_share = if app.animations_on() && same_layout {
                chat.cards[leader]
                    .process_collapse
                    .or(chat.reading_glide)
                    .map_or(0.0, |clock| clock.fade_out())
            } else {
                0.0
            };
            if transition_share > 0.0 {
                if let crate::app::agent::ActiveTurnProcess::FinalAnswer { answer_start, .. } =
                    process_state
                {
                    let opacity = (1.0 - READING_ANSWER_FADE_DEPTH * transition_share)
                        .clamp(1.0 - READING_ANSWER_FADE_DEPTH, 1.0);
                    reading_answer_fade = Some((answer_start, opacity));
                }
                let from_offset = chat.reading_from_offset.unwrap_or(0.0);
                let cur_signed = from_offset * transition_share;
                let mut walk = leader;
                if cur_signed < 0.0 {
                    let mut remaining = -cur_signed;
                    while walk > 0 && remaining > 0.0 {
                        walk -= 1;
                        let (height, laid) = {
                            let card = &mut chat.cards[walk];
                            if !card.process_hidden
                                && !card.in_tool_box
                                && card.tool_box_head.is_none()
                            {
                                layout_card(frame, app, card, width);
                                (card.display_height(), true)
                            } else {
                                (card.display_height(), false)
                            }
                        };
                        if laid {
                            laid_min = laid_min.min(walk);
                            laid_max = laid_max.max(walk + 1);
                        }
                        chat.heights.set(walk, height);
                        remaining -= height;
                    }
                } else {
                    let mut remaining = cur_signed;
                    while walk < chat.cards.len() && remaining > 0.0 {
                        let (height, laid) = {
                            let card = &mut chat.cards[walk];
                            if !card.process_hidden
                                && !card.in_tool_box
                                && card.tool_box_head.is_none()
                            {
                                layout_card(frame, app, card, width);
                                (card.display_height(), true)
                            } else {
                                (card.display_height(), false)
                            }
                        };
                        if laid {
                            laid_min = laid_min.min(walk);
                            laid_max = laid_max.max(walk + 1);
                        }
                        chat.heights.set(walk, height);
                        remaining -= height;
                        walk += 1;
                    }
                }
                chat.reading_animating = true;
                let pos = position_relative_to_card(&chat.cards, leader, cur_signed);
                chat.follow_pos = Some((chat.first + pos.0, pos.1));
                pos
            } else {
                chat.reading_from_offset = None;
                chat.reading_glide = None;
                chat.reading_animating = false;
                chat.follow_pos = Some((chat.first + leader, 0.0));
                (leader, 0.0)
            }
        } else {
            chat.reading_animating = false;
            let mut remaining = area.h;
            let mut target_first = 0;
            for index in (0..chat.cards.len()).rev() {
                let (height, laid) = {
                    let card = &mut chat.cards[index];
                    if !card.process_hidden && !card.in_tool_box && card.tool_box_head.is_none() {
                        layout_card(frame, app, card, width);
                        (card.display_height(), true)
                    } else {
                        (card.display_height(), false)
                    }
                };
                if laid {
                    laid_min = laid_min.min(index);
                    laid_max = laid_max.max(index + 1);
                }
                chat.heights.set(index, height);
                remaining -= height;
                target_first = index;
                if remaining <= 0.0 {
                    break;
                }
            }
            let target_offset = (-remaining).max(0.0);
            let in_process_phase = turn_running
                && matches!(
                    process_state,
                    crate::app::agent::ActiveTurnProcess::InProcess { .. }
                );
            chat.follow_layout = Some((width, area.h));
            let prev_pos = chat.follow_pos.and_then(|(prev_ordinal, prev_offset)| {
                let prev_first = prev_ordinal.checked_sub(chat.first)?;
                (prev_first < chat.cards.len()).then_some((prev_first, prev_offset))
            });
            let allow_smooth = app.animations_on()
                && !chat.process_animating
                && (same_layout || (chat.follow_forward_only && same_width))
                && (turn_running || chat.follow_smooth || chat.follow_animating);
            let hold_only = !allow_smooth && chat.follow_forward_only && same_width;
            let (first, offset) = if allow_smooth && let Some((prev_first, prev_offset)) = prev_pos
            {
                if target_first.saturating_sub(prev_first) > FOLLOW_MAX_CARDS_GAP {
                    chat.follow_animating = false;
                    chat.follow_smooth = false;
                    chat.follow_forward_only = false;
                    chat.follow_stepping = false;
                    chat.follow_step_wait_since = None;
                    chat.follow_step_wait_lag = 0.0;
                    chat.follow_last_tick = None;
                    (target_first, target_offset)
                } else {
                    let (target, held) = forward_only_follow(
                        (prev_first, prev_offset),
                        (target_first, target_offset),
                        turn_running || chat.follow_forward_only,
                    );
                    if !held {
                        chat.follow_forward_only = false;
                    }
                    let (target_first, target_offset) = target;
                    if !held {
                        for index in prev_first..target_first {
                            let (height, laid) = {
                                let card = &mut chat.cards[index];
                                if !card.process_hidden {
                                    layout_card(frame, app, card, width);
                                    (card.display_height(), true)
                                } else {
                                    (card.display_height(), false)
                                }
                            };
                            if laid {
                                laid_min = laid_min.min(index);
                                laid_max = laid_max.max(index + 1);
                            }
                            chat.heights.set(index, height);
                        }
                    }
                    let prev_offset = if held {
                        prev_offset
                    } else {
                        prev_offset.min(chat.cards[prev_first].display_height())
                    };
                    let lag = follow_distance(
                        &chat.cards,
                        (prev_first, prev_offset),
                        (target_first, target_offset),
                    );
                    if lag <= 0.5 {
                        chat.follow_animating = false;
                        chat.follow_smooth = held || turn_running;
                        chat.follow_stepping = false;
                        chat.follow_step_wait_since = None;
                        chat.follow_step_wait_lag = 0.0;
                        chat.follow_last_tick = None;
                        (target_first, target_offset)
                    } else if in_process_phase {
                        let now = std::time::Instant::now();
                        let step_threshold = (area.h * PROCESS_STEP_FRACTION)
                            .clamp(PROCESS_STEP_MIN, PROCESS_STEP_MAX);
                        if !chat.follow_stepping {
                            let grew = (lag - chat.follow_step_wait_lag).abs() > 0.5;
                            if grew || chat.follow_step_wait_since.is_none() {
                                chat.follow_step_wait_lag = lag;
                                chat.follow_step_wait_since = Some(now);
                            }
                            let idle_ready = chat.follow_step_wait_since.is_some_and(|since| {
                                now.saturating_duration_since(since) >= PROCESS_STEP_IDLE_SECS
                            });
                            if lag >= step_threshold || idle_ready {
                                chat.follow_stepping = true;
                                chat.follow_step_wait_since = None;
                                chat.follow_step_wait_lag = 0.0;
                            }
                        }
                        if chat.follow_stepping {
                            let dt = chat.follow_last_tick.map_or(1.0 / 60.0, |prev| {
                                now.saturating_duration_since(prev)
                                    .as_secs_f32()
                                    .clamp(0.0, 0.05)
                            });
                            let fraction = -(-dt / PROCESS_FOLLOW_RESPONSE_SECS).exp_m1();
                            let step = (lag * fraction).min(PROCESS_FOLLOW_MAX_SPEED * dt);
                            chat.follow_animating = true;
                            chat.follow_last_tick = Some(now);
                            follow_advance(&chat.cards, (prev_first, prev_offset), step)
                        } else {
                            chat.follow_animating = false;
                            chat.follow_smooth = true;
                            chat.follow_last_tick = None;
                            (prev_first, prev_offset)
                        }
                    } else {
                        let now = std::time::Instant::now();
                        let dt = chat.follow_last_tick.map_or(1.0 / 60.0, |prev| {
                            now.saturating_duration_since(prev)
                                .as_secs_f32()
                                .clamp(0.0, 0.05)
                        });
                        // Ease into the bottom as the gap closes, including when wrapping
                        // adds one whole line to the layout between frames.
                        let fraction = -(-dt / FOLLOW_RESPONSE_SECS).exp_m1();
                        let step = (lag * fraction).min(FOLLOW_MAX_SPEED * dt);
                        chat.follow_animating = true;
                        chat.follow_last_tick = Some(now);
                        follow_advance(&chat.cards, (prev_first, prev_offset), step)
                    }
                }
            } else if hold_only && let Some((prev_first, prev_offset)) = prev_pos {
                let (pos, held) = forward_only_follow(
                    (prev_first, prev_offset.min(chat.cards[prev_first].display_height())),
                    (target_first, target_offset),
                    true,
                );
                chat.follow_animating = false;
                chat.follow_smooth = held;
                chat.follow_forward_only = held;
                chat.follow_stepping = false;
                chat.follow_step_wait_since = None;
                chat.follow_step_wait_lag = 0.0;
                chat.follow_last_tick = None;
                pos
            } else {
                chat.follow_animating = false;
                chat.follow_smooth = false;
                chat.follow_forward_only = false;
                chat.follow_stepping = false;
                chat.follow_step_wait_since = None;
                chat.follow_step_wait_lag = 0.0;
                chat.follow_last_tick = None;
                (target_first, target_offset)
            };
            chat.follow_pos = Some((chat.first + first, offset));
            (first, offset)
        };
        let mut y = area.y - offset;
        let mut next = first;
        let mut visible = Vec::new();
        for index in first..chat.cards.len() {
            if y >= area.bottom() && chat.cards[index].display_height() > 0.0 {
                break;
            }
            next = index + 1;
            let ordinal = chat.first + index;
            if let Some(summary) = chat.cards[index].process_summary {
                let row = Rect::new(area.x, y, width, crate::app::agent::PROCESS_ROW);
                let hit = row.intersect(area);
                if hit.w > 0.0 && hit.h > 0.0 {
                    let p = app.palette.clone();
                    let (x, mouse_y) = app.mouse();
                    draw_button(frame, &p, row, area, hit.contains(x, mouse_y), false);
                    icons::chevron_turned(
                        frame,
                        (row.x + 10.0, center(row).1),
                        7.0,
                        chat.cards[index].process_share * std::f32::consts::FRAC_PI_2,
                        p.text_muted,
                        hit,
                    );
                    let mut label = if summary.tools == 0 {
                        t!("agent-process").to_owned()
                    } else {
                        t!("agent-process-tools", count = summary.tools)
                    };
                    if let Some(elapsed) = chat.cards[index].turn_elapsed {
                        let seconds = elapsed.as_secs();
                        let duration = format!("{}:{:02}", seconds / 60, seconds % 60);
                        label = t!(
                            "agent-process-duration",
                            summary = label.as_str(),
                            duration = duration.as_str()
                        );
                    }
                    let label = ellipsize(frame, &label, app.fonts.ui_small, row.w - 30.0);
                    ui_text_small(frame, app, row.x + 22.0, row, &label, p.text_muted, hit);
                    hits.push((hit, Hit::ToggleProcess(ordinal)));
                }
                y += row.h;
            }
            if chat.cards[index].process_hidden {
                chat.cards[index].layout = None;
                let display_height = chat.cards[index].display_height();
                chat.heights.set(index, display_height);
                continue;
            }
            if chat.cards[index].in_tool_box {
                continue;
            }
            if let Some(members) = chat.cards[index]
                .tool_box_head
                .as_ref()
                .map(|info| info.members.clone())
            {
                let turn_key = chat.cards[index].turn.clone();
                let share = chat.cards[index].process_share;
                let inner_w = width;
                let mut total_h = 0.0_f32;
                let mut expanded_extra = 0.0_f32;
                let mut member_heights = Vec::with_capacity(members.len());
                for &m in &members {
                    laid_min = laid_min.min(m);
                    laid_max = laid_max.max(m + 1);
                    let card = &mut chat.cards[m];
                    layout_card(frame, app, card, inner_w);
                    member_heights.push(card.height);
                    total_h += card.height;
                    if card.expanded {
                        expanded_extra +=
                            (card.height - crate::app::agent::TOOL_BOX_ROW_HEIGHT).max(0.0);
                    }
                }
                if let Some(info) = chat.cards[index].tool_box_head.as_mut() {
                    info.content_height = total_h;
                    info.expanded_extra = expanded_extra;
                }
                let box_h = chat.cards[index]
                    .tool_box_head
                    .as_ref()
                    .map_or(0.0, crate::app::agent::ToolBoxInfo::visible_height);
                let max_scroll = (total_h - box_h).max(0.0);
                let (offset_in_box, tool_scrollbar_opacity) = {
                    let scroll = chat.tool_box_scrolls.entry(turn_key.clone()).or_default();
                    scroll.max_scroll = max_scroll;
                    if max_scroll <= 0.0 {
                        scroll.offset = 0.0;
                        scroll.follow_bottom = true;
                        scroll.hide_scrollbar();
                        (0.0, 0.0)
                    } else {
                        if scroll.follow_bottom {
                            scroll.offset = max_scroll;
                        } else {
                            scroll.offset = scroll.offset.clamp(0.0, max_scroll);
                        }
                        let opacity = scroll.scrollbar_opacity(Instant::now(), app.animations_on());
                        (scroll.offset, opacity)
                    }
                };
                let visible_box_h = box_h * share;
                let box_rect = Rect::new(area.x, y, width, visible_box_h);
                let box_clip = area.intersect(box_rect);
                if box_clip.w > 0.0 && box_clip.h > 0.0 {
                    let mut ty = y - offset_in_box;
                    for (&m, &mh) in members.iter().zip(&member_heights) {
                        if ty + mh > box_clip.y && ty < box_clip.bottom() {
                            let m_ordinal = chat.first + m;
                            let m_streaming = chat.card_streaming(m);
                            let card = &mut chat.cards[m];
                            let mut ctx = CardDrawCtx {
                                app,
                                area: box_clip,
                                y: ty,
                                width: inner_w,
                                backend,
                                workspace_root: workspace_root.as_deref(),
                                streaming: m_streaming,
                                can_draft: false,
                                copied: copied.as_ref(),
                                hits: &mut hits,
                                visible: &mut visible,
                                text: &mut text,
                                command_scroll_hits: &mut command_scroll_hits,
                                images: &markdown_images,
                                pending_images: &mut pending_markdown_images,
                                find_query: &find_query,
                            };
                            if share < 1.0 {
                                frame.within(box_clip, |frame| {
                                    frame.with_opacity(share, |frame| {
                                        draw_card_content(frame, &mut ctx, card, m_ordinal, true);
                                    });
                                });
                            } else {
                                draw_card_content(frame, &mut ctx, card, m_ordinal, true);
                                if card.is_process() && ty + mh > area.y {
                                    card.process_was_visible = true;
                                }
                            }
                        }
                        ty += mh;
                    }
                    if max_scroll > 0.0 && visible_box_h > 4.0 {
                        if tool_scrollbar_opacity > 0.005 {
                            let (mx, my) = app.mouse();
                            let hovered = app.cursor_inside() && box_clip.contains(mx, my);
                            let track = Rect::new(
                                area.x + width - 3.0,
                                y + 2.0,
                                3.0,
                                (visible_box_h - 4.0).max(0.0),
                            );
                            let thumb_h = (track.h * (box_h / total_h)).max(18.0).min(track.h);
                            let fraction = (offset_in_box / max_scroll).clamp(0.0, 1.0);
                            let thumb_y = track.y + (track.h - thumb_h) * fraction;
                            let thumb_color = if hovered {
                                app.palette.text_muted.alpha(0.65 * tool_scrollbar_opacity)
                            } else {
                                app.palette.text_dim.alpha(0.35 * tool_scrollbar_opacity)
                            };
                            frame.rect_clipped_compat(
                                Rect::new(track.x, thumb_y, track.w, thumb_h),
                                thumb_color,
                                1.5,
                                box_clip,
                            );
                        }
                        tool_scroll_hits.push((box_clip, turn_key));
                    }
                }
                let display_height = chat.cards[index].display_height();
                chat.heights.set(index, display_height);
                y += visible_box_h;
                continue;
            }
            laid_min = laid_min.min(index);
            laid_max = laid_max.max(index + 1);
            // The footer (time + copy) is only painted once the message text has
            // fully streamed in, so it does not drift while lines are revealed.
            let streaming = chat.card_streaming(index);
            let can_draft = follow_up && chat.follow_up_question(index).is_some();
            let card = &mut chat.cards[index];
            layout_card(frame, app, card, width);
            let card_display_height = card.display_height();
            let compact = compact_tool_card(card);
            let gap = if compact { BUTTON_GAP } else { CARD_GAP };
            let card_body_h = card.height * card.process_share;
            let collapsing = card.process_share < 1.0;
            let card_area = if collapsing {
                // Keep the card's spacing outside the shrinking paint area, so
                // the following message owns its first row throughout the animation.
                area.intersect(Rect::new(area.x, y, width, (card_body_h - gap).max(0.0)))
            } else {
                area
            };
            let mut ctx = CardDrawCtx {
                app,
                area: card_area,
                y,
                width,
                backend,
                workspace_root: workspace_root.as_deref(),
                streaming,
                can_draft,
                copied: copied.as_ref(),
                hits: &mut hits,
                visible: &mut visible,
                text: &mut text,
                command_scroll_hits: &mut command_scroll_hits,
                images: &markdown_images,
                pending_images: &mut pending_markdown_images,
                find_query: &find_query,
            };
            if collapsing {
                if card_area.h > 0.0 {
                    frame.within(card_area, |frame| {
                        frame.with_opacity(card.process_share, |frame| {
                            draw_card_content(frame, &mut ctx, card, ordinal, false);
                        });
                    });
                }
            } else if let Some((answer_start, opacity)) = reading_answer_fade
                && index >= answer_start
                && opacity < 0.999
            {
                frame.with_opacity(opacity, |frame| {
                    draw_card_content(frame, &mut ctx, card, ordinal, false);
                });
            } else {
                draw_card_content(frame, &mut ctx, card, ordinal, false);
                if card.is_process() && y + card_body_h - gap > area.y {
                    card.process_was_visible = true;
                }
            }
            chat.heights.set(index, card_display_height);
            y += card_body_h;
        }
        const LAYOUT_OVERSCAN: usize = 3;
        let keep_start = first.saturating_sub(LAYOUT_OVERSCAN);
        let keep_end = (next + LAYOUT_OVERSCAN).min(chat.cards.len());
        let keep = chat.first + keep_start..chat.first + keep_end;
        let scan_start = chat.laid.start.min(chat.first + laid_min).max(chat.first);
        let scan_end = chat
            .laid
            .end
            .max(chat.first + laid_max)
            .min(chat.first + chat.cards.len());
        for ordinal in scan_start..scan_end {
            if !keep.contains(&ordinal) {
                chat.cards[ordinal - chat.first].layout = None;
            }
        }
        chat.laid = keep;
        let at_bottom = next == chat.cards.len() && y <= area.bottom() + 1.0;
        if at_bottom && chat.anchor.is_some() {
            chat.follow();
            chat.follow_pos = Some((chat.first + first, offset));
        }
        let before = chat.height_prefix(first);
        let position = before + offset;
        let mut total = position + y - area.y + chat.height_suffix(next);
        if chat.reading_anchor.is_some() || chat.follow_forward_only {
            total = total.max(position + area.h);
        }
        if total > area.h {
            let opacity = scrollbar_opacity;
            if opacity > 0.005 {
                let thumb = (area.h * area.h / total).max(18.0).min(area.h);
                let fraction = if at_bottom {
                    1.0
                } else {
                    (position / (total - area.h)).clamp(0.0, 1.0)
                };
                let y = area.y + (area.h - thumb) * fraction;
                frame.rect_clipped_compat(
                    Rect::new(area.right() - 4.0, y, 3.0, thumb),
                    app.palette.border.alpha(app.palette.border.a * opacity),
                    2.0,
                    area,
                );
            }
        } else {
            hide_scrollbar = true;
        }
        if let Some(enabled) = older.filter(|_| first == 0 && offset == 0.0) {
            let label = if enabled {
                t!("agent-load-older")
            } else {
                t!("agent-loading-older")
            };
            let button = Rect::new(area.right() - 128.0, area.y + 1.0, 117.0, 24.0);
            let mut overlay = Vec::new();
            Actions {
                app,
                frame,
                hits: &mut overlay,
            }
            .button(button, label, Hit::Older, true, enabled);
            hits.splice(0..0, overlay);
        } else if first == 0
            && offset == 0.0
            && let Some((kept, _)) = trimmed
        {
            let label = t!("agent-history-window", count = kept);
            let text_w = frame
                .measure_compat(AgentFont::Ui, app.fonts.ui_small, &label)
                .ceil();
            let badge_w = (text_w + 16.0).min((width - 8.0).max(0.0));
            if badge_w > 16.0 {
                let badge = Rect::new(area.right() - badge_w - 11.0, area.y + 1.0, badge_w, 22.0);
                surface(
                    frame,
                    badge,
                    app.palette.group_bg.alpha(0.92),
                    app.palette.border.alpha(0.5),
                    RADIUS_TAB,
                    area,
                );
                let inner = Rect::new(badge.x + 8.0, badge.y, (badge.w - 16.0).max(0.0), badge.h);
                let label = ellipsize(frame, &label, app.fonts.ui_small, inner.w);
                ui_text_small(
                    frame,
                    app,
                    inner.x,
                    inner,
                    &label,
                    app.palette.text_muted,
                    inner.intersect(area),
                );
            }
        }
        if !at_bottom && (chat.anchor.is_some() || chat.reading_anchor.is_some()) {
            let label = if chat.unread {
                t!("agent-unread")
            } else {
                t!("agent-bottom")
            };
            let button = Rect::new(area.right() - 128.0, area.bottom() - 29.0, 117.0, 26.0);
            // The overlay takes precedence over the content underneath it.
            surface(
                frame,
                button,
                app.palette.popup_bg,
                app.palette.border,
                RADIUS_ROW,
                area,
            );
            let mut overlay = Vec::new();
            Actions {
                app,
                frame,
                hits: &mut overlay,
            }
            .button(button.inset(1.0, 1.0), label, Hit::Follow, false, true);
            hits.splice(0..0, overlay);
        }
    }
    if hide_scrollbar {
        panel.hide_scrollbar();
    }
    panel.hits = hits;
    panel.text_hits = text.hits;
    panel.table_hits = text.table_hits;
    panel.command_scroll_hits = command_scroll_hits;
    panel.tool_scroll_hits = tool_scroll_hits;
    panel.markdown_images = markdown_images;
    panel.pending_markdown_images = pending_markdown_images;
}

struct CardDrawCtx<'a> {
    app: &'a App,
    area: Rect,
    y: f32,
    width: f32,
    backend: Backend,
    workspace_root: Option<&'a std::path::Path>,
    streaming: bool,
    can_draft: bool,
    copied: Option<&'a CopiedTarget>,
    hits: &'a mut Vec<(Rect, Hit)>,
    visible: &'a mut Vec<u32>,
    text: &'a mut SelectionPaint,
    command_scroll_hits: &'a mut Vec<(Rect, usize)>,
    images: &'a HashMap<String, winc_typeset::ImageSlot>,
    pending_images: &'a mut Vec<String>,
    find_query: &'a str,
}

fn draw_card_content(
    frame: &mut Frame<'_>,
    ctx: &mut CardDrawCtx<'_>,
    card: &Card,
    ordinal: usize,
    in_tool_box: bool,
) {
    let app = ctx.app;
    let area = ctx.area;
    let y = ctx.y;
    let width = ctx.width;
    let layout = card.layout.as_ref().expect("card laid out");
    let compact = compact_tool_card(card);
    let gap = if compact { BUTTON_GAP } else { CARD_GAP };
    ctx.text.card = ordinal;
    let block = Rect::new(
        area.x + width - layout.width,
        y,
        layout.width,
        card.height - gap,
    );
    let p = app.palette.clone();
    let header_height = card_header_height(card.item.kind);
    match card.item.kind {
        ItemKind::User => {
            let footer = if card.message_time.is_some() {
                MESSAGE_FOOTER + 2.0 * SIDEBAR_LIST_GAP
            } else {
                0.0
            };
            let bubble = Rect::new(
                block.x,
                y + header_height,
                block.w,
                (block.h - header_height - footer).max(0.0),
            );
            surface(
                frame,
                bubble,
                p.group_bg.mix(Color::hex(0x000000), 0.03),
                p.border.alpha(0.4),
                RADIUS_TAB,
                area,
            );
        }
        ItemKind::Message | ItemKind::Commentary => {}
        _ if compact => {}
        _ if card.is_command_card() && card.command_failed() => surface(
            frame,
            block,
            p.group_bg.mix(p.error, 0.04),
            p.error.alpha(0.55),
            RADIUS_TAB,
            area,
        ),
        _ => surface(
            frame,
            block,
            p.group_bg,
            p.border.alpha(0.6),
            RADIUS_TAB,
            area,
        ),
    }
    let name = match card.item.kind {
        ItemKind::User => t!("agent-user"),
        ItemKind::Message | ItemKind::Commentary => ctx.backend.name(),
        ItemKind::Command => t!("agent-command"),
        ItemKind::Read => t!("agent-read"),
        ItemKind::Search => t!("agent-search"),
        ItemKind::Test => t!("agent-test"),
        ItemKind::Subagent => t!("agent-subagent"),
        ItemKind::Plan => t!("agent-plan"),
        ItemKind::Compaction => t!("agent-compacted"),
        ItemKind::Error => t!("agent-turn-error"),
        ItemKind::FileChange => t!("agent-files"),
        ItemKind::Tool => t!("agent-tool"),
    };
    let mut actions = Actions {
        app,
        frame,
        hits: ctx.hits,
    };
    if matches!(card.item.kind, ItemKind::Message | ItemKind::User) {
        if !ctx.streaming
            && let Some((hour, minute)) = card.message_time
        {
            let (x, mouse_y) = app.mouse();
            let copy_w = 18.0;
            let copy = Rect::new(
                block.right() - CARD_PAD - copy_w + 2.0,
                block.bottom() - MESSAGE_FOOTER - SIDEBAR_LIST_GAP,
                copy_w,
                MESSAGE_FOOTER,
            );
            let hit = copy.intersect(area);
            draw_button(
                actions.frame,
                &p,
                copy,
                area,
                app.cursor_inside() && hit.contains(x, mouse_y),
                false,
            );
            if matches!(ctx.copied, Some(CopiedTarget::Message(copied)) if *copied == ordinal) {
                icons::done(actions.frame, center(copy), p.git_added, hit);
            } else {
                markdown::draw_copy_icon(actions.frame, center(copy), p.text_muted, hit);
            }
            if hit.w > 0.0 && hit.h > 0.0 {
                actions.hits.push((hit, Hit::CopyMessage(ordinal)));
            }
            let label = format!("{hour:02}:{minute:02}");
            let label_w = actions
                .frame
                .measure_compat(AgentFont::Ui, app.fonts.ui_small, &label);
            let time = Rect::new(copy.x - BUTTON_GAP - label_w, copy.y, label_w, copy.h);
            ui_text_small(
                actions.frame,
                app,
                time.x,
                time,
                &label,
                p.text_muted,
                time.intersect(area),
            );
            if ctx.can_draft {
                let label = t!("agent-follow-up-draft");
                let left = block.x + CARD_PAD;
                let room = (time.x - BUTTON_GAP - left).max(0.0);
                let bw = button_width(app, actions.frame, label).min(room);
                actions.button(
                    Rect::new(left, time.y, bw, time.h).intersect(area),
                    label,
                    Hit::DraftFromFollowUp(ordinal),
                    false,
                    true,
                );
            }
        }
    } else if card.item.kind != ItemKind::Commentary {
        let plan_header = match &layout.body {
            Body::Plan(plan) => Some((
                plan.completed == plan.total && plan.total > 0,
                plan.has_in_progress,
                plan.hidden_steps > 0 || card.expanded,
            )),
            _ => None,
        };
        let label = if let Body::Plan(plan) = &layout.body {
            format!("{name} · {}/{}", plan.completed, plan.total)
        } else if card.item.kind == ItemKind::Compaction {
            if card.done {
                t!("agent-compacted").to_owned()
            } else {
                t!("agent-compacting").to_owned()
            }
        } else if compact {
            let (base, status_note) = crate::app::agent::execution::compact_tool_label(
                &card.item,
                card.done,
                card.short_path.as_deref(),
                ctx.workspace_root,
            );
            if let Some(note) = status_note {
                format!("{base} · {note}")
            } else {
                base
            }
        } else {
            let status = if card.item.status.is_empty() {
                if card.done {
                    t!("agent-done-tool")
                } else {
                    t!("agent-running-tool")
                }
            } else {
                match card.item.status.as_str() {
                    "inProgress" => t!("agent-running-tool"),
                    "completed" => t!("agent-done-tool"),
                    "failed" => t!("agent-tool-failed"),
                    "declined" => t!("agent-deny"),
                    "interrupted" | "cancelled" => t!("agent-interrupted"),
                    status => status,
                }
            };
            format!("{name} · {status}")
        };
        // 统一左对齐并收紧左右边距：
        // - 执行过程 chevron：area.x + 10
        // - 统一工具滚动框内每条工具图标：area.x + 13（文字：area.x + 24）
        // 展开/收起工具卡片时保持同一缩进，避免标题水平跳动。
        let header_indent = if in_tool_box { 4.0 } else { 1.0 };
        let header = Rect::new(
            block.x + header_indent,
            y,
            (block.w - header_indent - 1.0).max(0.0),
            TREE_ROW,
        );
        draw_tool_heading(
            &mut actions,
            card,
            ordinal,
            header,
            area,
            &label,
            plan_header,
            ctx.copied,
        );
    }
    let row_top = y + header_height + content_top(card.item.kind);
    let clip = card_content_rect(
        Rect::new(
            block.x,
            row_top,
            block.w,
            (block.bottom() - row_top).max(0.0),
        ),
        card.item.kind,
    )
    .intersect(area);
    match &layout.body {
        Body::Lines(lines) => {
            if layout.user_overflow {
                let label = if card.expanded {
                    t!("agent-collapse-user-message")
                } else {
                    t!("agent-expand-user-message")
                };
                let padding = card_pad_x(card.item.kind);
                let bw =
                    button_width(app, actions.frame, label).min((block.w - 2.0 * padding).max(0.0));
                let row = Rect::new(
                    block.right() - padding - bw,
                    row_top + lines.len() as f32 * ROW,
                    bw,
                    ROW,
                );
                actions.button(
                    row.intersect(area),
                    label,
                    Hit::Expand(ordinal),
                    false,
                    true,
                );
            }
            let x = block.x + card_pad_x(card.item.kind);
            let first = ((clip.y - row_top) / ROW).floor().max(0.0) as usize;
            let total_chars: usize = lines.iter().map(|line| line.text.chars().count()).sum();
            let fade = stream_fade(app, card, total_chars);
            let mut base: usize = lines
                .iter()
                .take(first)
                .map(|line| line.text.chars().count())
                .sum();
            for (section, line) in lines.iter().enumerate().skip(first) {
                let ly = row_top + section as f32 * ROW;
                if ly >= clip.bottom() {
                    break;
                }
                let chars = line.text.chars().count();
                let rect = if card.item.kind == ItemKind::User {
                    Rect::new(block.x + 1.0, ly, (block.w - 2.0).max(0.0), ROW)
                } else {
                    Rect::new(x, ly, (clip.right() - x).max(0.0), ROW)
                };
                let baseline = ui_baseline(app, rect, app.fonts.ui);
                ctx.text.run(
                    actions.frame,
                    app,
                    section,
                    0,
                    x,
                    rect,
                    clip,
                    line.advances.clone(),
                    &line.text,
                    line.text.trim_end_matches(['\r', '\n']).chars().count(),
                );
                draw_stream_text(
                    actions.frame,
                    font(line.font, app.fonts.ui, Faux::default()),
                    x,
                    baseline,
                    &line.text,
                    base,
                    &line.advances,
                    app.palette.text,
                    clip,
                    fade,
                );
                base += chars;
            }
        }
        Body::Plan(plan) => {
            let x = block.x + card_pad_x(card.item.kind);
            plan::draw(&mut actions, plan, x, row_top, clip, ctx.text, card);
        }
        Body::Command(command) => {
            let left = block.x + CARD_PAD;
            let body_w = (block.w - 2.0 * CARD_PAD).max(0.0);
            command::draw(
                &mut actions,
                command,
                left,
                row_top,
                body_w,
                clip,
                card,
                ordinal,
                ctx.workspace_root,
                ctx.copied,
                ctx.text,
                ctx.command_scroll_hits,
            );
        }
        Body::Diff(diff) => {
            let left = block.x + CARD_PAD;
            let body_w = (block.w - 2.0 * CARD_PAD).max(0.0);
            diff::draw_card(
                &mut actions,
                diff,
                left,
                row_top,
                body_w,
                clip,
                card,
                ordinal,
                ctx.workspace_root,
                ctx.text,
            );
        }
        Body::Markdown(blocks) => {
            let left = block.x + CARD_PAD;
            let body_w = (block.w - 2.0 * CARD_PAD).max(0.0);
            if let Some((fy, fh, started)) = card.anchor_flash {
                let elapsed = started.elapsed().as_secs_f32();
                if elapsed < 1.2 {
                    let alpha = 0.16 * (1.0 - elapsed / 1.2);
                    let band = Rect::new(left - 2.0, row_top + fy, body_w + 4.0, fh);
                    actions.frame.rect_clipped_compat(
                        band,
                        app.palette.accent.alpha(alpha),
                        3.0,
                        clip,
                    );
                }
            }
            let mut shown = blocks.partition_point(|b| row_top + b.bottom() < clip.y);
            while let Some(b) = blocks.get(shown) {
                let top = row_top + b.top;
                if top >= clip.bottom() {
                    break;
                }
                let fade = (shown + 1 == blocks.len())
                    .then(|| stream_fade(app, card, b.laid.chars))
                    .flatten();
                markdown::draw(
                    &mut actions,
                    b,
                    left,
                    top,
                    clip,
                    ctx.visible,
                    ctx.text,
                    shown,
                    fade,
                    ctx.copied,
                    ctx.images,
                    ctx.pending_images,
                    ctx.find_query,
                );
                shown += 1;
            }
        }
    }
}

fn draw_header_badge(
    frame: &mut Frame<'_>,
    app: &App,
    bounds: (Rect, Rect),
    end: &mut f32,
    label: &str,
    colors: (Color, Color),
) -> bool {
    let (row, hit) = bounds;
    let (fg, bg) = colors;
    let w = frame
        .measure_compat(AgentFont::Ui, app.fonts.ui_small, label)
        .ceil()
        + SIDEBAR_GAP;
    if *end - w < row.x + row.w * 0.45 {
        return false;
    }
    let badge = Rect::new(*end - w, row.y + 3.0, w, row.h - 6.0);
    frame.rect_clipped_compat(badge, bg, RADIUS_ROW, hit);
    ui_text_small(frame, app, badge.x + 4.0, badge, label, fg, hit);
    *end = badge.x - SIDEBAR_LIST_GAP;
    true
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_tool_heading(
    actions: &mut Actions<'_, '_, '_>,
    card: &Card,
    ordinal: usize,
    row: Rect,
    clip: Rect,
    label: &str,
    plan_header: Option<(bool, bool, bool)>,
    copied: Option<&CopiedTarget>,
) {
    let app = actions.app;
    let p = app.palette.clone();
    let hit = row.intersect(clip);
    if hit.w <= 0.0 || hit.h <= 0.0 {
        return;
    }
    let expandable = plan_header.map_or(card.item.kind != ItemKind::Compaction, |(_, _, exp)| exp);
    let (x, y) = app.mouse();
    let row_hovered = app.cursor_inside() && hit.contains(x, y);
    let cmd_copied = matches!(copied, Some(CopiedTarget::Command(id)) if *id == ordinal);
    let right_chevron = row.right() - 8.0;
    let mut end = if !expandable {
        row.right() - 6.0
    } else {
        right_chevron - 9.0
    };
    let copy_button = (card.is_command_card() && (row_hovered || cmd_copied)).then(|| {
        let size = (row.h - 6.0).max(16.0);
        let rect = Rect::new(end - size, row.y + (row.h - size) / 2.0, size, size);
        end = rect.x - SIDEBAR_LIST_GAP;
        rect
    });
    let over_copy =
        copy_button.is_some_and(|rect| app.cursor_inside() && rect.intersect(hit).contains(x, y));

    if expandable {
        draw_button(
            actions.frame,
            &p,
            row,
            clip,
            row_hovered && !over_copy,
            false,
        );
    }
    if expandable {
        icons::chevron(
            actions.frame,
            (right_chevron, center(row).1),
            7.0,
            if card.expanded {
                icons::Direction::Down
            } else {
                icons::Direction::Right
            },
            p.text_muted,
            hit,
        );
    }
    if let Some(btn_rect) = copy_button {
        let btn_hit = btn_rect.intersect(hit);
        if btn_hit.w > 0.0 && btn_hit.h > 0.0 {
            if over_copy {
                actions
                    .frame
                    .rect_clipped_compat(btn_rect, p.hover, RADIUS_ROW, hit);
            }
            if cmd_copied {
                icons::done(actions.frame, center(btn_rect), p.git_added, hit);
            } else {
                markdown::draw_copy_icon(
                    actions.frame,
                    center(btn_rect),
                    if over_copy { p.text } else { p.text_muted },
                    hit,
                );
            }
            // Push copy before expand so `find_map` matches the icon button first.
            actions.hits.push((btn_hit, Hit::CopyCommand(ordinal)));
        }
    }

    if card.is_command_card() {
        // 从右向左按 耗时 -> 行数 -> 退出码 排列，保证失败徽章不会把耗时/行数挤偏。
        if let Some(ms) = card.command_duration_ms() {
            let text = command::format_duration(ms);
            draw_header_badge(
                actions.frame,
                app,
                (row, hit),
                &mut end,
                &text,
                (p.text_muted, p.text.alpha(0.06)),
            );
        }
        if !card.item.output.is_empty() {
            let lines = card.item.output.lines().count();
            let text = t!("agent-command-lines", count = lines);
            draw_header_badge(
                actions.frame,
                app,
                (row, hit),
                &mut end,
                &text,
                (p.text_muted, p.text.alpha(0.06)),
            );
        }
        if let Some(code) = card.item.exit_code.filter(|&code| code != 0) {
            let text = t!("agent-command-exit", code = code);
            draw_header_badge(
                actions.frame,
                app,
                (row, hit),
                &mut end,
                &text,
                (p.error, p.error.alpha(0.14)),
            );
        }
    } else if card.item.kind == ItemKind::FileChange
        && let Some(totals) = crate::app::agent::execution::card_diff_totals(&card.item)
    {
        for (count, sign, color) in [
            (totals.added, '+', p.git_added),
            (totals.removed, '−', p.git_deleted),
        ] {
            if count == 0 {
                continue;
            }
            let text = format!("{sign}{count}");
            if !draw_header_badge(
                actions.frame,
                app,
                (row, hit),
                &mut end,
                &text,
                (color, color.alpha(0.10)),
            ) {
                break;
            }
        }
    }
    let frame = &mut actions.frame;
    let glyph = (row.x + 9.0, center(row).1);
    if let Some((all_done, has_in_progress, _)) = plan_header {
        if all_done {
            icons::done(frame, glyph, p.git_added, hit);
        } else if has_in_progress {
            let seconds = icons::spin_turn() / winc_theme::SPIN_SPEED;
            let phase = seconds * std::f32::consts::TAU / 2.4;
            let opacity = 0.65 + 0.35 * phase.cos();
            icons::play_solid(frame, glyph, p.accent.alpha(opacity), hit);
        } else {
            frame.rect_clipped_compat(
                Rect::new(glyph.0 - 2.0, glyph.1 - 2.0, 4.0, 4.0),
                p.text_dim,
                2.0,
                hit,
            );
        }
    } else if card.is_command_card() {
        if card.command_failed() {
            icons::error(frame, glyph, p.error, hit);
        } else if card.item.status == "completed" || card.done {
            icons::done(frame, glyph, p.git_added, hit);
        } else if !card.done {
            let seconds = icons::spin_turn() / winc_theme::SPIN_SPEED;
            let phase = seconds * std::f32::consts::TAU / 2.4;
            let opacity = 0.6 + 0.35 * phase.cos();
            icons::play_solid(frame, glyph, p.accent.alpha(opacity), hit);
        } else {
            frame.rect_clipped_compat(
                Rect::new(glyph.0 - 2.0, glyph.1 - 2.0, 4.0, 4.0),
                p.text_dim,
                2.0,
                hit,
            );
        }
    } else {
        match card.item.status.as_str() {
            "completed" => icons::done(frame, glyph, p.git_added, hit),
            "failed" => icons::error(frame, glyph, p.error, hit),
            _ if card.done && card.item.status.is_empty() => {
                icons::done(frame, glyph, p.git_added, hit)
            }
            _ if !card.done => {
                let seconds = icons::spin_turn() / winc_theme::SPIN_SPEED;
                let phase = seconds * std::f32::consts::TAU / 2.4;
                let opacity = 0.6 + 0.35 * phase.cos();
                icons::play_solid(frame, glyph, p.accent.alpha(opacity), hit);
            }
            _ => frame.rect_clipped_compat(
                Rect::new(glyph.0 - 2.0, glyph.1 - 2.0, 4.0, 4.0),
                p.text_dim,
                2.0,
                hit,
            ),
        }
    }
    let text = Rect::new(row.x + 20.0, row.y, (end - row.x - 20.0).max(0.0), row.h);
    let label = truncate_end(frame, label, app.fonts.ui_small, text.w);
    ui_text_small(
        frame,
        app,
        text.x,
        text,
        &label,
        p.text_muted,
        text.intersect(hit),
    );
    if expandable {
        actions.hits.push((hit, Hit::Expand(ordinal)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winc_agent::ItemKind;

    #[test]
    fn card_content_clip_matches_the_wrapped_text_width() {
        let block = Rect::new(10.0, 20.0, 320.0, 160.0);
        for kind in [ItemKind::User, ItemKind::Message, ItemKind::Plan] {
            let pad_x = card_pad_x(kind);
            let content = card_content_rect(block, kind);
            assert!((content.x - (block.x + pad_x)).abs() < f32::EPSILON);
            assert!((content.right() - (block.right() - pad_x)).abs() < f32::EPSILON);
            assert!((content.w - (block.w - 2.0 * pad_x)).abs() < f32::EPSILON);
        }
    }

    #[test]
    fn streaming_follow_never_moves_toward_earlier_content() {
        let previous = (0, 80.0);
        let reflowed = (0, 40.0);
        assert_eq!(
            forward_only_follow(previous, reflowed, true),
            (previous, true)
        );

        let advanced = (1, 20.0);
        assert_eq!(
            forward_only_follow(previous, advanced, true),
            (advanced, false)
        );
        assert_eq!(
            forward_only_follow(previous, reflowed, false),
            (reflowed, false)
        );
    }

    #[test]
    fn settled_transcript_can_follow_collapsed_content_back_up() {
        let previous = (1, 20.0);
        let collapsed = (0, 90.0);
        assert_eq!(
            forward_only_follow(previous, collapsed, false),
            (collapsed, false)
        );
        assert_eq!(
            forward_only_follow(previous, collapsed, true),
            (previous, true)
        );
    }
}
