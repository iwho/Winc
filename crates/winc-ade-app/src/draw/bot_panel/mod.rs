//! Bot 右边栏卡片与定时任务页签绘制。

mod items;
mod tabs;

use super::*;
pub(super) use items::*;
pub(super) use tabs::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_bot_panel_pill(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    rect: Rect,
    clip: Rect,
    label: &str,
    active: bool,
    accent: bool,
    hover: (f32, f32),
) -> bool {
    let hovered = rect.contains(hover.0, hover.1) && clip.contains(hover.0, hover.1);
    let bg = if active {
        p.accent_fill
    } else if hovered {
        p.hover
    } else {
        p.group_bg
    };
    let fg = if active {
        p.text_on_accent
    } else if accent {
        p.accent
    } else if hovered {
        p.text
    } else {
        p.text_muted
    };
    frame.rect_clipped(rect, RADIUS_ROW - 1.0, bg, clip);
    let font = Font::ui(fonts.ui_small);
    let tw = frame.measure(font, label);
    let tx = (rect.x + (rect.w - tw) * 0.5).max(rect.x + 4.0);
    frame.text(
        font,
        (tx, fonts.ui_baseline(rect, fonts.ui_small)),
        label,
        fg,
        clip,
    );
    hovered
}

pub(super) fn draw_bot_tab_icon(
    frame: &mut Frame<'_>,
    tab: BotPanelTab,
    center: (f32, f32),
    color: Color,
    clip: Rect,
) {
    let (id, paths) = match tab {
        BotPanelTab::Overview => (
            "bot-tab-overview",
            r#"<rect x="3" y="3" width="6" height="6" rx="1"/><rect x="15" y="3" width="6" height="6" rx="1"/><rect x="3" y="15" width="6" height="6" rx="1"/><rect x="15" y="15" width="6" height="6" rx="1"/>"#,
        ),
        BotPanelTab::Items => (
            "bot-tab-items",
            r#"<path d="m3 6 2 2 4-4M13 6h8M3 13l2 2 4-4M13 13h8M3 20l2 2 4-4M13 20h8"/>"#,
        ),
        BotPanelTab::Chats => (
            "bot-tab-chats",
            r#"<path d="M13 12H7l-4 4V3h13v6M11 16v3h6l4 3V10h-2"/>"#,
        ),
        BotPanelTab::Files => ("bot-tab-files", r#"<path d="M3 8V4h7l3 3h8v13H3V8h18"/>"#),
        BotPanelTab::Schedules => (
            "bot-tab-schedules",
            r#"<rect x="3" y="5" width="18" height="16" rx="2"/><path d="M3 10h18M8 2v6M16 2v6M7 14h2M12 14h2M17 14h1M7 18h2M12 18h2"/>"#,
        ),
    };
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">{paths}</svg>"#
    );
    draw_mono_svg_icon(frame, id, &svg, center, 16.0, color, clip);
}

pub(super) fn draw_bot_panel_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    area: Rect,
    out: &mut DrawOutput,
) {
    // Host owns TOP_BAR and all primary tool navigation.
    let inner = Rect::new(
        area.x + 4.0,
        area.y + 2.0 + PANE_HEADER_HEIGHT,
        (area.w - 6.0).max(0.0),
        (area.h - 4.0 - PANE_HEADER_HEIGHT).max(0.0),
    );
    let hdr = Rect::new(inner.x, inner.y, inner.w, 0.0);
    let secondary = Rect::new(inner.x, hdr.bottom(), inner.w, 42.0);
    let font_small = Font::ui(fonts.ui_small);
    let tabs = [
        (BotPanelTab::Overview, "\u{6982}\u{89c8}"),
        (BotPanelTab::Items, "\u{4efb}\u{52a1}"),
        (BotPanelTab::Chats, "\u{4f1a}\u{8bdd}"),
        (BotPanelTab::Files, "\u{6587}\u{4ef6}"),
        (BotPanelTab::Schedules, "\u{8ba1}\u{5212}"),
    ];
    let width = ((secondary.w - 16.0) / 5.0).max(0.0);
    let open_items = state.bot_panel.items.received.len() + state.bot_panel.items.outgoing.len();
    let chat_activity = state.bot_panel.sessions.iter().any(|s| s.running)
        || state
            .bot_panel
            .active_bot_id
            .is_some_and(|id| state.unread_bots.contains(id));
    frame.rect_clipped(
        Rect::new(
            secondary.x + 8.0,
            secondary.bottom() - 1.0,
            (secondary.w - 16.0).max(0.0),
            1.0,
        ),
        0.0,
        p.border.alpha(0.55),
        secondary,
    );
    for (i, (tab, label)) in tabs.into_iter().enumerate() {
        let rect = Rect::new(
            secondary.x + 8.0 + i as f32 * width,
            secondary.y,
            width,
            secondary.h,
        );
        let clip = rect.intersect(secondary);
        let selected = state.bot_panel.tab == tab;
        if rect.contains(state.hover.0, state.hover.1) {
            frame.rect_clipped(
                Rect::new(
                    rect.x + 2.0,
                    rect.y + 3.0,
                    (rect.w - 4.0).max(0.0),
                    rect.h - 7.0,
                ),
                4.0,
                p.hover,
                clip,
            );
        }
        let label_w = frame.measure(font_small, label);
        let show_icon = width >= label_w + 28.0;
        let count =
            (tab == BotPanelTab::Items && open_items > 0 && width >= label_w + 56.0).then(|| {
                if open_items > 99 {
                    "99+".to_owned()
                } else {
                    open_items.to_string()
                }
            });
        let badge_w = count.as_ref().map_or(0.0, |text| {
            (frame.measure(font_small, text) + 10.0).max(18.0)
        });
        let dot = tab == BotPanelTab::Chats && chat_activity && width >= label_w + 44.0;
        let content_w = label_w
            + if show_icon { 22.0 } else { 0.0 }
            + if count.is_some() {
                badge_w + 6.0
            } else if dot {
                12.0
            } else {
                0.0
            };
        let x = rect.x + ((rect.w - content_w) * 0.5).max(2.0);
        if show_icon {
            draw_bot_tab_icon(
                frame,
                tab,
                (x + 8.0, rect.y + 20.0),
                if selected { p.accent } else { p.text_muted },
                clip,
            );
        }
        let tx = x + if show_icon { 22.0 } else { 0.0 };
        frame.text(
            font_small,
            (tx, fonts.ui_baseline(rect, fonts.ui_small)),
            label,
            if selected { p.text } else { p.text_muted },
            clip,
        );
        if let Some(count) = count {
            let badge = Rect::new(tx + label_w + 6.0, rect.y + 11.0, badge_w, 18.0);
            frame.rect_clipped(badge, 9.0, p.selected_inactive, clip);
            let tw = frame.measure(font_small, &count);
            frame.text(
                font_small,
                (
                    badge.x + (badge.w - tw) * 0.5,
                    fonts.ui_baseline(badge, fonts.ui_small),
                ),
                &count,
                p.text_muted,
                clip,
            );
        } else if dot {
            frame.rect_clipped(
                Rect::new(tx + label_w + 6.0, rect.y + 17.0, 6.0, 6.0),
                3.0,
                p.git_added,
                clip,
            );
        }
        if selected {
            frame.rect_clipped(
                Rect::new(x - 2.0, secondary.bottom() - 2.0, content_w + 4.0, 2.0),
                0.0,
                p.accent,
                clip,
            );
        }
        push_hit(out, rect, secondary, HitTarget::SelectBotPanelTab(tab));
    }

    // 当前 Bot 身份栏（绑定单个 Bot 实例，不展示多 Bot 切换条）
    let mut content_top = secondary.bottom() + 6.0;
    let bar = Rect::new(inner.x + 10.0, content_top, (inner.w - 20.0).max(0.0), 24.0);
    if let Some(active_id) = state.bot_panel.active_bot_id {
        let active_bot = state.bots.iter().find(|b| b.id == active_id);
        let name = state
            .bot_panel
            .active_bot_name
            .or_else(|| active_bot.map(|b| b.name.as_str()))
            .unwrap_or(active_id);
        let avatar_size = 18.0;
        let avatar_rect = Rect::new(
            bar.x,
            bar.y + (bar.h - avatar_size) * 0.5,
            avatar_size,
            avatar_size,
        );
        draw_bot_avatar(
            frame,
            p,
            fonts,
            name,
            active_bot.and_then(|b| b.avatar.as_deref()),
            active_bot.and_then(|b| b.color),
            avatar_rect,
            avatar_size * 0.5,
            (fonts.ui_small - 1.0).max(9.0),
            bar,
        );

        let open_count = state.bot_panel.items.received.len();
        let badge_text = if open_count > 0 {
            t!("ade-bot-items-pending-count", count = open_count)
        } else {
            String::new()
        };
        let badge_w = if badge_text.is_empty() {
            0.0
        } else {
            frame.measure(font_small, &badge_text) + 12.0
        };
        let name_x = avatar_rect.right() + 6.0;
        let name_budget =
            (bar.right() - name_x - if badge_w > 0.0 { badge_w + 6.0 } else { 0.0 }).max(24.0);
        let label = ellipsize(frame, name, fonts.ui_small, name_budget);
        frame.text(
            Font::ui(fonts.ui_small).bold(),
            (name_x, fonts.ui_baseline(bar, fonts.ui_small)),
            &label,
            p.text,
            bar,
        );
        if badge_w > 0.0 {
            let badge_h = 18.0;
            let badge_rect = Rect::new(
                bar.right() - badge_w,
                bar.y + (bar.h - badge_h) * 0.5,
                badge_w,
                badge_h,
            );
            frame.rect_clipped(badge_rect, badge_h * 0.5, p.accent.alpha(0.14), bar);
            let tw = frame.measure(font_small, &badge_text);
            frame.text(
                font_small,
                (
                    badge_rect.x + (badge_rect.w - tw) * 0.5,
                    fonts.ui_baseline(badge_rect, fonts.ui_small),
                ),
                &badge_text,
                p.accent,
                badge_rect.intersect(bar),
            );
        }
    } else {
        frame.text(
            font_small,
            (bar.x + 2.0, fonts.ui_baseline(bar, fonts.ui_small)),
            t!("ade-bot-not-selected"),
            p.text_dim,
            bar,
        );
    }
    content_top = bar.bottom() + 6.0;
    frame.rect(
        Rect::new(
            inner.x + 10.0,
            content_top - 3.0,
            (inner.w - 20.0).max(0.0),
            1.0,
        ),
        p.border.alpha(0.18),
    );

    let body = Rect::new(
        inner.x + 8.0,
        content_top,
        (inner.w - 16.0).max(0.0),
        (inner.bottom() - content_top - 8.0).max(0.0),
    );
    if body.w <= 8.0 || body.h <= 8.0 {
        out.bot_panel_max_scroll = 0.0;
        return;
    }

    if state.bot_panel.active_bot_id.is_none() {
        let msg = t!("ade-bot-select-hint");
        let mw = frame.measure(font_small, msg);
        let text_rect = Rect::new(body.x, body.y + (body.h - 24.0) * 0.5, body.w, 24.0);
        frame.text(
            font_small,
            (
                text_rect.x + ((text_rect.w - mw) * 0.5).max(0.0),
                fonts.ui_baseline(text_rect, fonts.ui_small),
            ),
            msg,
            p.text_dim,
            body,
        );
        out.bot_panel_max_scroll = 0.0;
        return;
    }

    let content_h = match state.bot_panel.tab {
        BotPanelTab::Overview => draw_bot_panel_overview(frame, p, fonts, state, body, out),
        BotPanelTab::Items => draw_bot_panel_items_tab(frame, p, fonts, state, body, out),
        BotPanelTab::Chats => draw_bot_panel_chats_tab(frame, p, fonts, state, body, out),
        BotPanelTab::Files => draw_bot_panel_files_tab(frame, p, fonts, state, body, out),
        BotPanelTab::Schedules => draw_bot_panel_schedules_tab(frame, p, fonts, state, body, out),
    };
    out.bot_panel_max_scroll = (content_h - body.h).max(0.0);
}

pub(super) fn draw_bot_panel_schedules_tab(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    body: Rect,
    out: &mut DrawOutput,
) -> f32 {
    let font = Font::ui(fonts.ui_small);
    let mut y = body.y - state.bot_panel.scroll;
    let start = y;
    let header = Rect::new(body.x, y, body.w, 28.0);
    frame.text(
        font,
        (header.x + 6.0, fonts.ui_baseline(header, fonts.ui_small)),
        &t!("ade-bot-schedules-count", count = state.bot_panel.schedules.len()),
        p.text_dim,
        body,
    );
    let refresh = Rect::new(header.right() - 46.0, y, 44.0, BUTTON_SMALL);
    draw_bot_panel_pill(
        frame,
        p,
        fonts,
        refresh,
        body,
        t!("ade-common-refresh"),
        false,
        false,
        state.hover,
    );
    let hit = refresh.intersect(body);
    if hit.h > 0.0 {
        push_top_hit(out, hit, HitTarget::RefreshSchedules);
    }
    y += 34.0;
    if state.bot_panel.schedules.is_empty() {
        let row = Rect::new(body.x, y, body.w, 32.0);
        frame.text(
            font,
            (row.x + 6.0, fonts.ui_baseline(row, fonts.ui_small)),
            t!("ade-bot-schedules-empty"),
            p.text_dim,
            body,
        );
        return y + 32.0 - start;
    }
    let bot_id = state.bot_panel.active_bot_id.unwrap_or_default();
    let now = crate::now_secs();
    for sched in state.bot_panel.schedules {
        if state.bot_panel.focus == Some(sched.id.as_str()) {
            out.bot_panel_scroll_to = Some(y - start);
        }
        let history = state
            .snapshot
            .schedule_history
            .iter()
            .filter(|run| run.bot_id == bot_id && run.schedule_id == sched.id)
            .enumerate()
            .max_by_key(|(idx, run)| (run.started_at, *idx))
            .map(|(_, run)| run);
        let extra_height = if history.is_some() { 24.0 } else { 0.0 };
        let card = Rect::new(body.x, y, body.w, 146.0 + extra_height);
        frame.rect_clipped(card, RADIUS_ROW, p.group_bg, body);
        let toggle = Rect::new(card.right() - 54.0, y + 6.0, 48.0, BUTTON_SMALL);
        let title = Rect::new(card.x + 8.0, y + 6.0, (card.w - 70.0).max(0.0), 24.0);
        frame.text(
            font.bold(),
            (title.x, fonts.ui_baseline(title, fonts.ui_small)),
            &sched.title,
            p.text,
            title.intersect(body),
        );
        draw_bot_panel_pill(
            frame,
            p,
            fonts,
            toggle,
            body,
            if sched.enabled {
                t!("ade-bot-schedule-enabled")
            } else {
                t!("ade-bot-schedule-paused")
            },
            sched.enabled,
            false,
            state.hover,
        );
        let hit = toggle.intersect(body);
        if hit.h > 0.0 {
            push_top_hit(
                out,
                hit,
                HitTarget::ToggleScheduleEnabled {
                    bot_id: bot_id.into(),
                    schedule_id: sched.id.clone(),
                },
            );
        }
        let run = state
            .bot_panel
            .schedule_runs
            .get(&schedule_run_key(bot_id, &sched.id));
        let next = if sched.enabled {
            t!(
                "ade-bot-schedule-next",
                hint = format_schedule_next_hint(run.and_then(|r| r.next_run_at), now),
            )
        } else {
            t!("ade-bot-schedule-paused-state").to_owned()
        };
        let last = run
            .filter(|r| r.last_status.is_some() || r.last_run_at.is_some())
            .map(|r| {
                t!(
                    "ade-bot-schedule-last",
                    status = r.last_run_at.map_or_else(|| "—".into(), |t| t.to_string()),
                    trigger =
                        crate::schedules::status_label(r.last_status.as_deref().unwrap_or("—")),
                )
            })
            .unwrap_or_else(|| t!("ade-bot-schedule-never-ran").to_owned());
        let mut rows = vec![format_schedule_cadence(&sched.expr), next, last];
        if let Some(run) = history {
            let trigger = match run.trigger {
                ScheduleTriggerKind::Scheduled => t!("ade-bot-schedule-trigger-scheduled"),
                ScheduleTriggerKind::Manual => t!("ade-bot-schedule-trigger-manual"),
            };
            rows.push(format!(
                "{} · {}{}",
                trigger,
                crate::schedules::status_label(run.status.as_key()),
                run.summary
                    .as_deref()
                    .map(|s| format!(" · {}", crate::schedules::short_summary(s)))
                    .unwrap_or_default()
            ));
        }
        for (index, text) in rows.iter().enumerate() {
            let row = Rect::new(
                card.x + 8.0,
                y + 34.0 + index as f32 * 24.0,
                (card.w - 16.0).max(0.0),
                24.0,
            );
            frame.text(
                font,
                (row.x, fonts.ui_baseline(row, fonts.ui_small)),
                text,
                p.text_dim,
                row.intersect(body),
            );
        }
        for (index, label) in [t!("ade-common-run"), t!("ade-common-delete")]
            .iter()
            .enumerate()
        {
            let rect = Rect::new(
                card.x + 8.0 + index as f32 * 54.0,
                y + 114.0 + extra_height,
                48.0,
                BUTTON_SMALL,
            );
            draw_bot_panel_pill(
                frame,
                p,
                fonts,
                rect,
                body,
                label,
                false,
                false,
                state.hover,
            );
            let target = if index == 0 {
                HitTarget::RunScheduleNow {
                    bot_id: bot_id.into(),
                    schedule_id: sched.id.clone(),
                }
            } else {
                HitTarget::DeleteSchedule {
                    bot_id: bot_id.into(),
                    schedule_id: sched.id.clone(),
                }
            };
            let hit = rect.intersect(body);
            if hit.h > 0.0 {
                push_top_hit(out, hit, target);
            }
        }
        y += card.h + 8.0;
    }
    y - start
}
