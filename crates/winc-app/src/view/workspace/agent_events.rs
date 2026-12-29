//! 工作区右栏「智能体」事件流面板的绘制。

use cpui_render::{Font, Frame, Rect};

use super::*;
use crate::app::workspace::agent_events::AgentStreamEventKind;

const TURN_HEADER_H: f32 = 28.0;
const EVENT_ROW_H: f32 = 28.0;
const TURN_GAP: f32 = 8.0;
const PAD_X: f32 = 10.0;
const TIMELINE_X: f32 = 16.0;
const ROW_TEXT_X: f32 = 28.0;
const SCROLLBAR_W: f32 = 4.0;

pub(in crate::view) fn draw_agent_events(app: &mut App, frame: &mut Frame<'_>) {
    let sidebar = app.layout.sidebar;
    if sidebar.w <= 0.0 || sidebar.h <= 0.0 {
        app.panels.sidebar.agent_events.clear_hits();
        return;
    }

    let session_id = app
        .agent
        .as_deref()
        .and_then(|panel| panel.selected.clone());
    app.panels
        .sidebar
        .agent_events
        .sync_session(session_id.as_deref());

    let stream = app.current_agent_event_stream();
    let header = Rect::new(sidebar.x, sidebar.y + TOP_BAR, sidebar.w, SIDEBAR_HEADER);
    let body = Rect::new(
        sidebar.x,
        header.bottom(),
        sidebar.w,
        (sidebar.bottom() - header.bottom()).max(0.0),
    );
    app.panels.sidebar.agent_events.body = body;
    app.panels.sidebar.agent_events.hits.clear();

    let p = app.palette.clone();
    let clip = sidebar;

    // 标题栏：左为「事件流」，右为轮次/事件数量概览。
    frame.rect_clipped(
        Rect::new(header.x, header.bottom() - 1.0, header.w, 1.0),
        0.0,
        p.separator,
        clip,
    );
    ui_text_small(
        frame,
        app,
        header.x + PAD_X,
        header,
        "\u{4e8b}\u{4ef6}\u{6d41}",
        p.text_muted,
        header.intersect(clip),
    );
    if stream.total_events > 0 {
        let summary = format!(
            "{} \u{8f6e} \u{00b7} {} \u{4e2a}\u{6587}\u{4ef6}",
            stream.turns.len(),
            stream.total_events
        );
        let sw = frame.measure(Font::ui(app.fonts.ui_small), &summary);
        ui_text_small(
            frame,
            app,
            (header.right() - PAD_X - sw).max(header.x + PAD_X + 60.0),
            header,
            &summary,
            p.text_dim,
            header.intersect(clip),
        );
    }

    if body.h <= 0.0 {
        return;
    }

    let body_clip = body.intersect(clip);

    // 空状态提示。
    if stream.turns.is_empty() {
        app.panels.sidebar.agent_events.content_height = 0.0;
        app.panels.sidebar.agent_events.max_scroll = 0.0;
        app.panels.sidebar.agent_events.scroll = 0.0;
        let msg = if !stream.has_session {
            "\u{5f53}\u{524d}\u{6ca1}\u{6709}\u{6d3b}\u{52a8}\u{4f1a}\u{8bdd}"
        } else {
            "\u{672c}\u{4f1a}\u{8bdd}\u{6682}\u{65e0}\u{6587}\u{4ef6}\u{7f16}\u{8f91}\u{8bb0}\u{5f55}"
        };
        let mw = frame.measure(Font::ui(app.fonts.ui_small), msg);
        let row = Rect::new(body.x, body.y + (body.h - 24.0).max(0.0) * 0.4, body.w, 24.0);
        ui_text_small(
            frame,
            app,
            body.x + (body.w - mw).max(0.0) * 0.5,
            row,
            msg,
            p.text_dim,
            body_clip,
        );
        return;
    }

    // 计算总内容高度与滚动边界。
    let mut content_h = 6.0;
    for (ti, turn) in stream.turns.iter().enumerate() {
        if ti > 0 {
            content_h += TURN_GAP;
        }
        content_h += TURN_HEADER_H;
        content_h += turn.events.len() as f32 * EVENT_ROW_H;
    }
    content_h += 8.0;

    let max_scroll = (content_h - body.h).max(0.0);
    app.panels.sidebar.agent_events.content_height = content_h;
    app.panels.sidebar.agent_events.max_scroll = max_scroll;
    if app.panels.sidebar.agent_events.follow_bottom {
        app.panels.sidebar.agent_events.scroll = max_scroll;
    } else {
        app.panels.sidebar.agent_events.scroll =
            app.panels.sidebar.agent_events.scroll.clamp(0.0, max_scroll);
    }
    let scroll = app.panels.sidebar.agent_events.scroll;

    let hovered_row = match app.pointer.hover {
        Hover::AgentEventRow(idx) => Some(idx),
        _ => None,
    };
    let selected_key = app.panels.sidebar.agent_events.selected.clone();

    let mut y = body.y + 6.0 - scroll;
    let mut hit_idx = 0usize;

    for (ti, turn) in stream.turns.iter().enumerate() {
        if ti > 0 {
            y += TURN_GAP;
        }
        let turn_rect = Rect::new(body.x, y, body.w, TURN_HEADER_H);
        let events_top = y + TURN_HEADER_H;
        let events_bottom = events_top + turn.events.len() as f32 * EVENT_ROW_H;

        if turn_rect.bottom() >= body.y && turn_rect.y <= body.bottom() {
            if ti > 0 {
                frame.rect_clipped(
                    Rect::new(body.x + PAD_X, turn_rect.y - TURN_GAP * 0.5, body.w - PAD_X * 2.0, 1.0),
                    0.0,
                    p.separator,
                    body_clip,
                );
            }
            let badge = format!("\u{7b2c} {} \u{8f6e}", turn.number);
            let badge_w = frame.measure(Font::ui(app.fonts.ui_small), &badge);
            let badge_rect = Rect::new(body.x + PAD_X, turn_rect.y + 5.0, badge_w + 10.0, 18.0);
            frame.rect_clipped(badge_rect, 4.0, p.accent.alpha(0.14), body_clip);
            ui_text_small(
                frame,
                app,
                badge_rect.x + 5.0,
                badge_rect,
                &badge,
                p.accent,
                body_clip,
            );

            let count_label = format!("{} \u{4e2a}\u{6587}\u{4ef6}", turn.edited_file_count);
            let count_w = frame.measure(Font::ui(app.fonts.ui_small), &count_label);
            let count_x = body.right() - PAD_X - count_w;
            ui_text_small(
                frame,
                app,
                count_x,
                turn_rect,
                &count_label,
                p.text_dim,
                body_clip,
            );

            if !turn.prompt.is_empty() {
                let px = badge_rect.right() + 8.0;
                let max_pw = (count_x - px - 8.0).max(0.0);
                if max_pw > 24.0 {
                    let prompt_clip = body_clip.intersect(Rect::new(px, turn_rect.y, max_pw, turn_rect.h));
                    ui_text_small(
                        frame,
                        app,
                        px,
                        turn_rect,
                        &turn.prompt,
                        p.text_muted,
                        prompt_clip,
                    );
                }
            }
        }

        // 本轮左侧时间轴竖线。
        if !turn.events.is_empty() && events_bottom >= body.y && events_top <= body.bottom() {
            let line_y = events_top + 4.0;
            let line_h = (events_bottom - events_top - 8.0).max(0.0);
            if line_h > 0.0 {
                frame.rect_clipped(
                    Rect::new(body.x + TIMELINE_X, line_y, 1.0, line_h),
                    0.0,
                    p.separator,
                    body_clip,
                );
            }
        }

        y = events_top;
        for event in &turn.events {
            let row = Rect::new(body.x, y, body.w, EVENT_ROW_H);
            let current_idx = hit_idx;
            hit_idx += 1;

            match &event.kind {
                AgentStreamEventKind::FileEdit {
                    path,
                    display,
                    name,
                    dir,
                    stats,
                } => {
                    app.panels.sidebar.agent_events.hits.push((
                        row,
                        event.key.clone(),
                        path.clone(),
                        display.clone(),
                    ));

                    if row.bottom() >= body.y && row.y <= body.bottom() {
                        let is_selected = selected_key.as_ref() == Some(&event.key);
                        let is_hovered = hovered_row == Some(current_idx);
                        let row_bg_rect = row.inset(6.0, 1.0);
                        if is_selected {
                            frame.rect_clipped(row_bg_rect, RADIUS_ROW, p.selected, body_clip);
                        } else if is_hovered {
                            frame.rect_clipped(row_bg_rect, RADIUS_ROW, p.hover, body_clip);
                        }

                        // 时间轴节点圆点。
                        let dot_r = 3.0;
                        let dot_x = body.x + TIMELINE_X + 0.5 - dot_r;
                        let dot_y = row.y + row.h * 0.5 - dot_r;
                        frame.rect_clipped(
                            Rect::new(dot_x, dot_y, dot_r * 2.0, dot_r * 2.0),
                            dot_r,
                            if is_selected || is_hovered {
                                p.accent
                            } else {
                                p.text_dim
                            },
                            body_clip,
                        );

                        // 右侧：时间（仅实时事件）+ 增删行数。
                        let mut right_edge = body.right() - PAD_X - if max_scroll > 0.0 { 4.0 } else { 0.0 };
                        if let Some((hour, minute)) = event.time {
                            let time_text = format!("{hour:02}:{minute:02}");
                            let tw = frame.measure(Font::ui(app.fonts.ui_small), &time_text);
                            right_edge -= tw;
                            ui_text_small(
                                frame,
                                app,
                                right_edge,
                                row,
                                &time_text,
                                p.text_dim,
                                body_clip,
                            );
                            right_edge -= 8.0;
                        }
                        if let Some(st) = stats {
                            if st.removed > 0 {
                                let del = format!("-{}", st.removed);
                                let dw = frame.measure(Font::ui(app.fonts.ui_small), &del);
                                right_edge -= dw;
                                ui_text_small(
                                    frame,
                                    app,
                                    right_edge,
                                    row,
                                    &del,
                                    p.git_deleted,
                                    body_clip,
                                );
                                right_edge -= 5.0;
                            }
                            if st.added > 0 {
                                let add = format!("+{}", st.added);
                                let aw = frame.measure(Font::ui(app.fonts.ui_small), &add);
                                right_edge -= aw;
                                ui_text_small(
                                    frame,
                                    app,
                                    right_edge,
                                    row,
                                    &add,
                                    p.git_added,
                                    body_clip,
                                );
                                right_edge -= 8.0;
                            }
                        }

                        // 左侧：文件名 + 相对父目录。
                        let text_x = body.x + ROW_TEXT_X;
                        let max_text_w = (right_edge - text_x).max(0.0);
                        if max_text_w > 0.0 {
                            let text_clip =
                                body_clip.intersect(Rect::new(text_x, row.y, max_text_w, row.h));
                            let name_end = ui_text(
                                frame,
                                app,
                                text_x,
                                row,
                                name,
                                if is_selected || is_hovered {
                                    p.text
                                } else {
                                    p.text_muted
                                },
                                text_clip,
                            );
                            if !dir.is_empty() && name_end + 8.0 < right_edge {
                                ui_text_small(
                                    frame,
                                    app,
                                    name_end + 6.0,
                                    row,
                                    dir,
                                    p.text_dim,
                                    text_clip,
                                );
                            }
                        }
                    }
                }
            }
            y += EVENT_ROW_H;
        }
    }

    // 滚动条。
    if max_scroll > 0.0 {
        let track_h = (body.h - 8.0).max(0.0);
        let thumb_h = ((body.h / content_h) * track_h).clamp(24.0, track_h);
        let ratio = (scroll / max_scroll).clamp(0.0, 1.0);
        let thumb_y = body.y + 4.0 + (track_h - thumb_h) * ratio;
        frame.rect_clipped(
            Rect::new(body.right() - SCROLLBAR_W - 2.0, thumb_y, SCROLLBAR_W, thumb_h),
            SCROLLBAR_W * 0.5,
            p.text_dim.alpha(0.35),
            body_clip,
        );
    }
}
