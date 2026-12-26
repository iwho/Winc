//! Agent session usage, runtime status, and worktree controls.

use super::*;

pub(super) fn draw_session_usage(
    app: &App,
    frame: &mut Frame<'_>,
    panel: &mut Panel,
    body: Rect,
    top: f32,
) -> f32 {
    let summary = panel.token_summary();
    let tier = panel.account_tier.as_deref();
    let harness_line = panel
        .harness
        .as_ref()
        .and_then(|runtime| runtime.lock().ok())
        .map(|guard| {
            let (enabled, recall, learn) = guard.status_summary();
            format!("{enabled} · {recall} · {learn}")
        });
    if summary.is_none() && tier.is_none() && harness_line.is_none() {
        return top + SIDEBAR_GAP;
    }
    let p = &*app.palette;
    let fraction = summary.as_ref().and_then(|(_, fraction)| *fraction);
    let usage_alert = fraction.and_then(|fraction| {
        if fraction > 0.90 {
            Some(p.error)
        } else if fraction > 0.70 {
            Some(p.warning)
        } else {
            None
        }
    });
    let detail_line_height = (app.fonts.ui_small * 1.6).ceil().max(24.0);
    let detail_top = if summary.is_some() {
        let track = Rect::new(body.x, top, body.w, 2.0);
        frame.rect_clipped_compat(track, p.switch_off, 1.0, track);
        if let Some(fraction) = fraction {
            frame.rect_clipped_compat(
                Rect::new(track.x, track.y, track.w * fraction, track.h),
                usage_alert.unwrap_or(p.accent),
                1.0,
                track,
            );
        }
        track.bottom() + SIDEBAR_LIST_GAP
    } else {
        top
    };
    let can_compact = panel.can_compact();
    let compacting = panel.compacting();
    let show_compact =
        compacting || (panel.supports_compact() && fraction.is_some_and(|used| used > 0.30));
    let compact_label = if compacting {
        t!("agent-compacting")
    } else {
        t!("agent-compact")
    };
    let compact_w = if show_compact {
        button_width(app, frame, compact_label).min(body.w * 0.4)
    } else {
        0.0
    };
    let detail_w = if compact_w > 0.0 {
        (body.w - compact_w - BUTTON_GAP).max(0.0)
    } else {
        body.w
    };
    let detail = Rect::new(body.x, detail_top, detail_w, detail_line_height);
    if compact_w > 0.0 {
        let btn_h = detail_line_height.min(BUTTON_SMALL);
        let btn_y = detail_top + (detail_line_height - btn_h) * 0.5;
        let compact_rect = Rect::new(body.right() - compact_w, btn_y, compact_w, btn_h);
        let mut actions = Actions {
            app,
            frame,
            hits: &mut panel.hits,
        };
        if let Some(color) = usage_alert {
            actions.alert_button(
                compact_rect,
                compact_label,
                Hit::Compact,
                can_compact,
                color,
            );
        } else {
            actions.button(
                compact_rect,
                compact_label,
                Hit::Compact,
                false,
                can_compact,
            );
        }
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let mut quotas = Vec::new();
    for (minutes, period) in [
        (300, t!("agent-quota-five")),
        (10080, t!("agent-quota-week")),
    ] {
        let Some(limit) = panel
            .rate_limits
            .iter()
            .find(|limit| limit.minutes == minutes)
        else {
            continue;
        };
        let remaining = format!("{:.0}%", limit.remaining);
        let mut text = t!(
            "agent-quota-remaining",
            period = period,
            remaining = remaining.as_str()
        );
        if let Some(reset) = limit.resets_at
            && let Some((weekday, hour, minute)) = local_reset_time(reset)
        {
            let reset_label = if minutes == 300 {
                format!("{hour:02}:{minute:02}")
            } else {
                let weekdays = [
                    t!("agent-mon"),
                    t!("agent-tue"),
                    t!("agent-wed"),
                    t!("agent-thu"),
                    t!("agent-fri"),
                    t!("agent-sat"),
                    t!("agent-sun"),
                ];
                let (today, now_hour, now_minute) = local_reset_time(now).unwrap_or((0, 0, 0));
                let week_end = u64::from(7 - today) * 86400
                    - u64::from(now_hour) * 3600
                    - u64::from(now_minute) * 60;
                let day = weekdays[weekday as usize];
                if reset.saturating_sub(now) >= week_end {
                    t!("agent-next-weekday", day = day)
                } else {
                    day.to_owned()
                }
            };
            text.push_str(&t!("agent-quota-reset", reset = reset_label.as_str()));
        }
        let color = if minutes == 300 && limit.remaining < 20.0 {
            p.error
        } else if minutes == 300 && limit.remaining < 50.0 {
            p.warning
        } else {
            p.text_muted
        };
        quotas.push((text, color));
    }
    if let Some(cost) = panel.cost_summary() {
        quotas.push((cost, p.text_muted));
    }
    if let Some(tier) = tier {
        quotas.push((tier.to_owned(), p.text_muted));
    }
    let label = summary.as_ref().map_or("", |(label, _)| label.as_str());
    let token_w = if label.is_empty() {
        0.0
    } else {
        frame.measure_compat(AgentFont::Ui, app.fonts.ui_small, label)
    };
    let quota_w: f32 = quotas
        .iter()
        .map(|(text, _)| {
            frame.measure_compat(AgentFont::Ui, app.fonts.ui_small, text) + SIDEBAR_GAP
        })
        .sum();
    let inline = label.is_empty() || token_w + quota_w + SIDEBAR_GAP <= detail.w;
    if !label.is_empty() {
        let token = ellipsize(frame, label, app.fonts.ui_small, detail.w);
        ui_text_small(frame, app, detail.x, detail, &token, p.text_muted, detail);
    }
    let mut bottom = detail.bottom();
    let mut x = if label.is_empty() {
        detail.x
    } else {
        detail.right() - quota_w + SIDEBAR_GAP
    };
    for (text, color) in quotas {
        if inline {
            let width = frame.measure_compat(AgentFont::Ui, app.fonts.ui_small, &text);
            let bounds = Rect::new(
                x,
                detail.y,
                width.min(detail.right() - x).max(0.0),
                detail_line_height,
            );
            ui_text_small(frame, app, x, bounds, &text, color, bounds);
            x += width + SIDEBAR_GAP;
        } else {
            for line in wrap_text(&text, detail.w.max(1.0), |text| {
                frame.measure_compat(AgentFont::Ui, app.fonts.ui_small, text)
            }) {
                let bounds = Rect::new(detail.x, bottom, detail.w, detail_line_height);
                ui_text_small(frame, app, bounds.x, bounds, line, color, bounds);
                bottom += detail_line_height;
            }
        }
    }
    if let Some(line) = harness_line {
        let clipped = ellipsize(frame, &line, app.fonts.ui_small, body.w);
        let row = Rect::new(body.x, bottom, body.w, detail_line_height);
        ui_text_small(frame, app, row.x, row, &clipped, p.text_muted, row);
        bottom += detail_line_height;
    }
    bottom + SIDEBAR_GAP
}

fn collect_quota_lines(panel: &Panel, p: &Palette) -> Vec<(String, Color)> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let mut quotas = Vec::new();
    for (minutes, period) in [
        (300, t!("agent-quota-five")),
        (10080, t!("agent-quota-week")),
    ] {
        let Some(limit) = panel
            .rate_limits
            .iter()
            .find(|limit| limit.minutes == minutes)
        else {
            continue;
        };
        let remaining = format!("{:.0}%", limit.remaining);
        let mut text = t!(
            "agent-quota-remaining",
            period = period,
            remaining = remaining.as_str()
        );
        if let Some(reset) = limit.resets_at
            && let Some((weekday, hour, minute)) = local_reset_time(reset)
        {
            let reset_label = if minutes == 300 {
                format!("{hour:02}:{minute:02}")
            } else {
                let weekdays = [
                    t!("agent-mon"),
                    t!("agent-tue"),
                    t!("agent-wed"),
                    t!("agent-thu"),
                    t!("agent-fri"),
                    t!("agent-sat"),
                    t!("agent-sun"),
                ];
                let (today, now_hour, now_minute) = local_reset_time(now).unwrap_or((0, 0, 0));
                let week_end = u64::from(7 - today) * 86400
                    - u64::from(now_hour) * 3600
                    - u64::from(now_minute) * 60;
                let day = weekdays[weekday as usize];
                if reset.saturating_sub(now) >= week_end {
                    t!("agent-next-weekday", day = day)
                } else {
                    day.to_owned()
                }
            };
            text.push_str(&t!("agent-quota-reset", reset = reset_label.as_str()));
        }
        let color = if minutes == 300 && limit.remaining < 20.0 {
            p.error
        } else if minutes == 300 && limit.remaining < 50.0 {
            p.warning
        } else {
            p.text_muted
        };
        quotas.push((text, color));
    }
    if let Some(cost) = panel.cost_summary() {
        quotas.push((cost, p.text_muted));
    }
    if let Some(tier) = panel.account_tier.as_deref() {
        quotas.push((tier.to_owned(), p.text_muted));
    }
    quotas
}

/// 在输入框底部发送区左侧绘制上下文用量圆环进度图标（点击可固定浮层，悬停展开详情）。
pub(super) fn draw_usage_ring(
    app: &App,
    frame: &mut Frame<'_>,
    panel: &mut Panel,
    rect: Rect,
) {
    let p = &*app.palette;
    let (mx, my) = app.mouse();
    let hovered = app.cursor_inside() && rect.contains(mx, my);
    draw_button(frame, p, rect, rect, hovered, panel.usage_popover_open);
    let summary = panel.token_summary();
    let fraction = summary
        .as_ref()
        .and_then(|(_, f)| *f)
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    let ring_color = if fraction > 0.90 {
        p.error
    } else if fraction > 0.70 {
        p.warning
    } else if fraction > 0.0 {
        p.text
    } else {
        p.text_muted
    };
    let (cx, cy) = center(rect);
    let radius = 6.2;
    let track = [Stroke::Arc(cx, cy, radius, 0.0, std::f32::consts::TAU)];
    frame.stroke(&track, 1.8, p.border.alpha(0.75), rect);
    if fraction > 0.01 {
        let start = -std::f32::consts::FRAC_PI_2;
        let end = start + std::f32::consts::TAU * fraction;
        let arc = [Stroke::Arc(cx, cy, radius, start, end)];
        frame.stroke(&arc, 2.0, ring_color, rect);
    }
    panel.hits.push((rect, Hit::ToggleUsagePopover));
}

/// 在圆环进度图标上方绘制上下文用量详情卡片（token 数、进度条、重置时间、费用与压缩按钮）。
pub(super) fn draw_usage_popover(
    app: &App,
    frame: &mut Frame<'_>,
    panel: &mut Panel,
    body: Rect,
    anchor: Rect,
) {
    let p = &*app.palette;
    let summary = panel.token_summary();
    let fraction = summary.as_ref().and_then(|(_, f)| *f);
    let quotas = collect_quota_lines(panel, p);
    let can_compact = panel.can_compact();
    let compacting = panel.compacting();
    let show_compact = compacting || panel.supports_compact();
    let pad = 12.0;
    let width = 300.0_f32.min((body.w - 8.0).max(180.0));
    let bar_h = 5.0;
    let header_h = 22.0;
    let line_h = 18.0;
    let compact_h = if show_compact { 26.0 + 8.0 } else { 0.0 };
    let hint_h = 18.0;
    let quotas_h = quotas.len() as f32 * line_h + if quotas.is_empty() { 0.0 } else { 6.0 };
    let height = pad * 2.0 + header_h + 8.0 + bar_h + 10.0 + hint_h + quotas_h + compact_h;
    let x = (anchor.right() - width).clamp(body.x, (body.right() - width).max(body.x));
    let y = (anchor.y - BUTTON_GAP - height).max(body.y);
    let card = Rect::new(x, y, width, height);
    panel.usage_popover_rect = card;
    surface(frame, card, p.popup_bg, p.border, RADIUS_ROW + 6.0, body);

    let inner_x = card.x + pad;
    let inner_w = (card.w - pad * 2.0).max(0.0);
    let mut cy = card.y + pad;

    // 标题行：「上下文」 + token 用量（如 372.8k/1M (36%)）
    let header = Rect::new(inner_x, cy, inner_w, header_h);
    let title = t!("agent-context-title");
    ui_text(frame, app, header.x, header, title, p.text, card);
    if let Some((label, _)) = &summary {
        let lw = frame.measure_compat(AgentFont::Ui, app.fonts.ui_small, label);
        ui_text_small(
            frame,
            app,
            (header.right() - lw).max(header.x + 56.0),
            header,
            label,
            p.text_muted,
            card,
        );
    }
    cy += header_h + 8.0;

    // 圆角进度条
    let track = Rect::new(inner_x, cy, inner_w, bar_h);
    frame.rect_clipped(track, bar_h * 0.5, p.switch_off, card);
    let fill_frac = fraction.unwrap_or(0.0).clamp(0.0, 1.0);
    let fill_color = if fill_frac > 0.90 {
        p.error
    } else if fill_frac > 0.70 {
        p.warning
    } else {
        p.text
    };
    if fill_frac > 0.005 {
        frame.rect_clipped(
            Rect::new(track.x, track.y, (track.w * fill_frac).max(bar_h), bar_h),
            bar_h * 0.5,
            fill_color,
            card,
        );
    }
    cy += bar_h + 10.0;

    let hint = if summary.is_some() {
        t!("agent-context-hint")
    } else {
        t!("agent-context-empty")
    };
    let hint_rect = Rect::new(inner_x, cy, inner_w, hint_h);
    ui_text_small(frame, app, hint_rect.x, hint_rect, hint, p.text_dim, card);
    cy += hint_h;

    if !quotas.is_empty() {
        cy += 6.0;
        for (text, color) in quotas {
            let row = Rect::new(inner_x, cy, inner_w, line_h);
            let clipped = ellipsize(frame, &text, app.fonts.ui_small, inner_w);
            ui_text_small(frame, app, row.x, row, &clipped, color, card);
            cy += line_h;
        }
    }

    if show_compact {
        cy += 8.0;
        let compact_label = if compacting {
            t!("agent-compacting")
        } else {
            t!("agent-compact")
        };
        let btn_w = button_width(app, frame, compact_label).min(inner_w);
        let btn = Rect::new(card.right() - pad - btn_w, cy, btn_w, 26.0);
        let mut actions = Actions {
            app,
            frame,
            hits: &mut panel.hits,
        };
        if fill_frac > 0.70 {
            actions.alert_button(
                btn,
                compact_label,
                Hit::Compact,
                can_compact,
                if fill_frac > 0.90 { p.error } else { p.warning },
            );
        } else {
            actions.button(btn, compact_label, Hit::Compact, false, can_compact);
        }
    }
}

pub(super) fn draw_status(
    app: &App,
    frame: &mut Frame<'_>,
    panel: &mut Panel,
    area: Rect,
    project_matches: bool,
) -> f32 {
    let max_rows = ((area.h / BUTTON_SMALL) as usize).min(3);
    if max_rows == 0 {
        return area.bottom();
    }
    let p = &*app.palette;
    let stall = panel.stall_state(Instant::now(), app.config.agent_stall_timeout());
    let warning = stall.is_some()
        || panel.error.is_some()
        || panel.connection != Connection::Ready
        || !project_matches
        || panel.approval().is_some()
        || panel.elicitation().is_some();
    let status_color = if warning { p.warning } else { p.text_muted };
    let status = if !project_matches && panel.root.is_some() {
        t!("agent-project-changed", name = panel.backend.name()).into()
    } else {
        panel.status_for(stall)
    };
    let elapsed = panel.turn_elapsed().map(|elapsed| {
        let seconds = elapsed.as_secs();
        let duration = format!("{}:{:02}", seconds / 60, seconds % 60);
        let label = t!("agent-elapsed", duration = duration.as_str());
        (duration, label)
    });
    let action_button = if let Some(reason) = stall {
        let label = if reason == StallReason::Connecting {
            t!("agent-force-reconnect")
        } else {
            t!("agent-force-retry")
        };
        Some((label, Hit::ForceReconnect, true))
    } else if panel.can_stop() {
        Some((t!("agent-stop"), Hit::Stop, false))
    } else {
        None
    };
    let stop_w = action_button.as_ref().map_or(0.0, |(label, _, _)| {
        button_width(app, frame, label).min(area.w)
    });
    let elapsed_w = elapsed.as_ref().map_or(0.0, |(_, label)| {
        (frame
            .measure_compat(AgentFont::Ui, app.fonts.ui_small, label)
            .ceil()
            + 17.0)
            .min((area.w - stop_w - 2.0 * SIDEBAR_GAP).max(0.0) * 0.6)
    });
    let elapsed_end = area.right()
        - if stop_w > 0.0 {
            stop_w + SIDEBAR_GAP
        } else {
            0.0
        };
    let status_x = area.x + BUTTON_SMALL - BUTTON_GAP;
    let status_end = elapsed_end
        - if elapsed_w > 0.0 {
            elapsed_w + SIDEBAR_GAP
        } else {
            0.0
        };
    let status_w = (status_end - SIDEBAR_GAP - status_x).max(0.0);
    let rows = wrap_text(&status, status_w.max(4.0), |text| {
        frame.measure_compat(AgentFont::Ui, app.fonts.ui_small, text)
    });
    let top = area.bottom() - BUTTON_SMALL * rows.len().clamp(1, max_rows) as f32;
    let glyph = (area.x + 8.0, top + BUTTON_SMALL / 2.0);
    if warning {
        icons::warning(frame, glyph, p.warning, area);
    } else if panel.busy() {
        icons::spinner(
            frame,
            glyph,
            5.0,
            icons::spin_turn() * RUNNING_SPIN_SCALE,
            p.accent,
            area,
        );
    } else {
        frame.rect_clipped_compat(
            Rect::new(glyph.0 - 2.5, glyph.1 - 2.5, 5.0, 5.0),
            p.text_dim,
            2.5,
            area,
        );
    }
    for (index, text) in rows.iter().take(max_rows).enumerate() {
        let line = Rect::new(
            status_x,
            top + BUTTON_SMALL * index as f32,
            status_w,
            BUTTON_SMALL,
        );
        let text = if index + 1 == max_rows && rows.len() > max_rows {
            truncate_end(frame, &format!("{text}…"), app.fonts.ui_small, line.w)
                .into_owned()
                .into()
        } else {
            truncate_end(frame, text, app.fonts.ui_small, line.w)
        };
        ui_text_small(
            frame,
            app,
            line.x,
            line,
            &text,
            status_color,
            line.intersect(area),
        );
    }
    if let Some((duration, label)) = elapsed {
        let line = Rect::new(elapsed_end - elapsed_w, top, elapsed_w, BUTTON_SMALL);
        let label_w = frame.measure_compat(AgentFont::Ui, app.fonts.ui_small, &label);
        let (label, width) = if label_w + 17.0 <= line.w {
            (label, label_w)
        } else {
            let width = frame.measure_compat(AgentFont::Ui, app.fonts.ui_small, &duration);
            (duration, width)
        };
        let text_x = line.right() - width;
        if text_x - line.x >= 17.0 {
            icons::clock(frame, (text_x - 10.0, center(line).1), p.text_muted, line);
        }
        ui_text_small(
            frame,
            app,
            text_x.max(line.x),
            line,
            &label,
            p.text_muted,
            line,
        );
    }
    if let Some((action_label, action_hit, emphasize)) = action_button
        && stop_w > 0.0
    {
        let stop = Rect::new(area.right() - stop_w, top + 2.0, stop_w, BUTTON_SMALL - 4.0);
        let border = if emphasize { p.warning } else { p.border };
        surface(frame, stop, p.group_bg, border, RADIUS_ROW, area);
        Actions {
            app,
            frame,
            hits: &mut panel.hits,
        }
        .button(stop.inset(1.0, 1.0), action_label, action_hit, false, true);
    }
    top
}

/// Local weekday (Monday = 0), hour and minute for a Unix timestamp.
#[cfg(unix)]
#[allow(unsafe_code)]
fn local_reset_time(seconds: u64) -> Option<(u32, u32, u32)> {
    let seconds: libc::time_t = seconds.try_into().ok()?;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: both pointers refer to valid storage for this call.
    if unsafe { libc::localtime_r(&seconds, tm.as_mut_ptr()).is_null() } {
        return None;
    }
    // SAFETY: localtime_r succeeded and initialized tm.
    let tm = unsafe { tm.assume_init() };
    Some((
        ((tm.tm_wday + 6) % 7) as u32,
        tm.tm_hour as u32,
        tm.tm_min as u32,
    ))
}

/// Local weekday (Monday = 0), hour and minute for a Unix timestamp.
#[cfg(windows)]
#[allow(unsafe_code)]
fn local_reset_time(seconds: u64) -> Option<(u32, u32, u32)> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let ticks = seconds
        .checked_add(11_644_473_600)?
        .checked_mul(10_000_000)?;
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    // SAFETY: SYSTEMTIME contains only integer fields, for which zero is valid.
    let mut utc: SYSTEMTIME = unsafe { std::mem::zeroed() };
    // SAFETY: SYSTEMTIME contains only integer fields, for which zero is valid.
    let mut local: SYSTEMTIME = unsafe { std::mem::zeroed() };
    // SAFETY: input and output pointers are valid; null selects the system timezone.
    if unsafe {
        FileTimeToSystemTime(&file, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0
    } {
        return None;
    }
    Some((
        (u32::from(local.wDayOfWeek) + 6) % 7,
        u32::from(local.wHour),
        u32::from(local.wMinute),
    ))
}
