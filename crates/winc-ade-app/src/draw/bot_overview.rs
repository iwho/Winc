//! Read-only projection of existing Bot records. No synthetic progress or events.
use super::*;

struct Activity {
    at: u64,
    label: String,
    target: HitTarget,
}

fn activities(panel: &BotPanelState<'_>) -> Vec<Activity> {
    let mut rows = Vec::new();
    for item in panel
        .items
        .received
        .iter()
        .chain(&panel.items.outgoing)
        .chain(&panel.items.done)
    {
        rows.push(Activity {
            at: item.updated_at,
            label: t!("ade-overview-activity-item", title = item.title.as_str()),
            target: HitTarget::ShowBotItem(item.id.clone()),
        });
    }
    for dispatch in &panel.dispatches {
        rows.push(Activity {
            at: dispatch.updated_at,
            label: t!(
                "ade-overview-activity-dispatch",
                title = dispatch.branch.as_str(),
                status = dispatch_status_label(dispatch.status),
            ),
            target: HitTarget::JumpBotItemWorktree(dispatch.worktree.clone()),
        });
    }
    if let Some(bot) = panel.active_bot_id {
        for schedule in panel.schedules {
            if let Some(run) = panel
                .schedule_runs
                .get(&schedule_run_key(bot, &schedule.id))
                && let Some(at) = run.last_run_at
            {
                rows.push(Activity {
                    at,
                    label: t!(
                        "ade-overview-activity-schedule",
                        title = schedule.title.as_str(),
                        status = run
                            .last_status
                            .as_deref()
                            .unwrap_or(t!("ade-overview-activity-ran")),
                    ),
                    target: HitTarget::ShowBotSchedule(schedule.id.clone()),
                });
            }
        }
    }
    rows.retain(|row| row.at > 0);
    rows.sort_by(|a, b| b.at.cmp(&a.at).then(a.label.cmp(&b.label)));
    rows.truncate(12);
    rows
}

fn scheduled_next<'a>(panel: &'a BotPanelState<'_>) -> Vec<(&'a ScheduleRecord, u64)> {
    let Some(bot) = panel.active_bot_id else {
        return Vec::new();
    };
    let mut rows: Vec<_> = panel
        .schedules
        .iter()
        .filter(|s| s.enabled)
        .filter_map(|s| {
            panel
                .schedule_runs
                .get(&schedule_run_key(bot, &s.id))?
                .next_run_at
                .filter(|at| *at > 0)
                .map(|at| (s, at))
        })
        .collect();
    rows.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.id.cmp(&b.0.id)));
    rows
}

pub(super) fn draw_bot_panel_overview(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    body: Rect,
    out: &mut DrawOutput,
) -> f32 {
    let panel = &state.bot_panel;
    let start = body.y - panel.scroll;
    let mut y = start;
    let n = state
        .delivery_items
        .iter()
        .filter(|i| pending(i) && Some(i.to_bot.as_str()) == panel.active_bot_id)
        .count();
    overview_row(
        frame,
        p,
        fonts,
        state,
        body,
        &mut y,
        &t!("ade-overview-pending-delivery-cta", count = n),
        Some(HitTarget::SelectView(MainView::Delivery)),
        out,
    );
    let waiting: Vec<_> = panel.sessions.iter().filter(|s| s.waiting).collect();
    let running: Vec<_> = panel
        .sessions
        .iter()
        .filter(|s| s.running && !s.waiting)
        .collect();
    let dispatches: Vec<_> = panel
        .dispatches
        .iter()
        .filter(|d| matches!(d.status, DispatchStatus::Running | DispatchStatus::Queued))
        .collect();
    let status = if !waiting.is_empty() {
        t!("ade-overview-status-waiting")
    } else if !running.is_empty() || !dispatches.is_empty() {
        t!("ade-overview-status-working")
    } else if panel.sessions.iter().any(|s| s.failed) {
        t!("ade-overview-status-failed")
    } else {
        t!("ade-overview-status-idle")
    };
    overview_row(
        frame,
        p,
        fonts,
        state,
        body,
        &mut y,
        &t!("ade-overview-status-line", status = status),
        None,
        out,
    );

    y = draw_bot_panel_section_header(
        frame,
        p,
        fonts,
        body,
        y,
        t!("ade-overview-section-waiting"),
        waiting.len(),
    );
    if waiting.is_empty() {
        overview_row(
            frame,
            p,
            fonts,
            state,
            body,
            &mut y,
            t!("ade-overview-empty-waiting"),
            None,
            out,
        );
    }
    for s in waiting {
        y = draw_bot_session_card(frame, p, fonts, state, body, y, s, out);
    }

    y = draw_bot_panel_section_header(
        frame,
        p,
        fonts,
        body,
        y,
        t!("ade-overview-section-items"),
        panel.items.received.len(),
    );
    if panel.items.received.is_empty() {
        overview_row(
            frame,
            p,
            fonts,
            state,
            body,
            &mut y,
            t!("ade-overview-empty-items"),
            None,
            out,
        );
    }
    for item in &panel.items.received {
        overview_row(
            frame,
            p,
            fonts,
            state,
            body,
            &mut y,
            &item.title,
            Some(HitTarget::ShowBotItem(item.id.clone())),
            out,
        );
    }

    y = draw_bot_panel_section_header(
        frame,
        p,
        fonts,
        body,
        y,
        t!("ade-overview-section-working"),
        running.len() + dispatches.len(),
    );
    if running.is_empty() && dispatches.is_empty() {
        overview_row(
            frame,
            p,
            fonts,
            state,
            body,
            &mut y,
            t!("ade-overview-empty-working"),
            None,
            out,
        );
    }
    for s in running {
        y = draw_bot_session_card(frame, p, fonts, state, body, y, s, out);
    }
    for d in dispatches {
        y = draw_bot_dispatch_card(frame, p, fonts, state, body, y, d, out);
    }

    let next = scheduled_next(panel);
    y = draw_bot_panel_section_header(
        frame,
        p,
        fonts,
        body,
        y,
        t!("ade-overview-section-next"),
        next.len(),
    );
    if next.is_empty() {
        overview_row(
            frame,
            p,
            fonts,
            state,
            body,
            &mut y,
            t!("ade-overview-empty-next"),
            Some(HitTarget::SelectBotPanelTab(BotPanelTab::Schedules)),
            out,
        );
    }
    for (schedule, at) in next {
        overview_row(
            frame,
            p,
            fonts,
            state,
            body,
            &mut y,
            &format!(
                "{} · {}",
                schedule.title,
                format_schedule_next_hint(Some(at), crate::now_secs())
            ),
            Some(HitTarget::ShowBotSchedule(schedule.id.clone())),
            out,
        );
    }

    let recent = activities(panel);
    y = draw_bot_panel_section_header(
        frame,
        p,
        fonts,
        body,
        y,
        t!("ade-overview-section-recent"),
        recent.len(),
    );
    if recent.is_empty() {
        overview_row(
            frame,
            p,
            fonts,
            state,
            body,
            &mut y,
            t!("ade-overview-empty-recent"),
            None,
            out,
        );
    }
    for row in recent {
        overview_row(
            frame,
            p,
            fonts,
            state,
            body,
            &mut y,
            &format!(
                "{} · {}",
                format_relative_time(row.at, state.now_secs),
                row.label
            ),
            Some(row.target),
            out,
        );
    }
    overview_row(
        frame,
        p,
        fonts,
        state,
        body,
        &mut y,
        t!("ade-overview-view-bot-files"),
        Some(HitTarget::SelectBotPanelTab(BotPanelTab::Files)),
        out,
    );
    (y - start).max(0.0)
}

#[allow(clippy::too_many_arguments)]
fn overview_row(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    body: Rect,
    y: &mut f32,
    text: &str,
    target: Option<HitTarget>,
    out: &mut DrawOutput,
) {
    let lines = wrap_lines(frame, text, fonts.ui_small, (body.w - 16.0).max(1.0));
    let height = (lines.len().max(1) as f32 * 18.0 + 12.0).max(32.0);
    let row = Rect::new(body.x, *y, body.w, height);
    let hovered = target.is_some() && row.contains(state.hover.0, state.hover.1);
    frame.rect_clipped(
        row,
        RADIUS_ROW,
        if hovered { p.hover } else { p.group_bg },
        body,
    );
    for (i, line) in lines.iter().enumerate() {
        let band = Rect::new(
            row.x + 8.0,
            row.y + 6.0 + i as f32 * 18.0,
            (row.w - 16.0).max(0.0),
            18.0,
        );
        frame.text(
            Font::ui(fonts.ui_small),
            (band.x, fonts.ui_baseline(band, fonts.ui_small)),
            line,
            if target.is_some() { p.text } else { p.text_dim },
            band.intersect(body),
        );
    }
    if let Some(target) = target {
        push_hit(out, row, body, target);
    }
    *y = row.bottom() + 6.0;
}


pub(super) fn pending(i: &BotItemRecord) -> bool {
    i.status == BotItemStatus::Open && matches!(i.kind, BotItemKind::Plan | BotItemKind::Merge)
}

fn bot_display_name<'a>(state: &'a DrawState<'_>, id: &'a str) -> &'a str {
    state
        .bots
        .iter()
        .find(|b| b.id == id)
        .map_or(id, |b| b.name.as_str())
}

fn short_sha(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

fn risk_badge(risk: &str, p: &Palette) -> (&'static str, Color) {
    match risk {
        "low" => (t!("ade-delivery-risk-low"), p.accent),
        "medium" => (t!("ade-delivery-risk-medium"), p.warning),
        "high" => (t!("ade-delivery-risk-high"), p.error),
        _ => (t!("ade-delivery-risk-unknown"), p.warning),
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_badge(
    frame: &mut Frame<'_>,
    fonts: ShellFonts,
    x: f32,
    y: f32,
    h: f32,
    label: &str,
    fg: Color,
    bg: Color,
    edge: Color,
    clip: Rect,
) -> f32 {
    let font = Font::ui(fonts.ui_small);
    let w = frame.measure(font, label) + 14.0;
    let rect = Rect::new(x, y, w, h);
    draw_surface(frame, rect, bg, edge, h * 0.5, clip);
    frame.text(
        font,
        (rect.x + 7.0, fonts.ui_baseline(rect, fonts.ui_small)),
        label,
        fg,
        rect.intersect(clip),
    );
    w
}

struct ButtonSpec {
    label: String,
    primary: bool,
    target: HitTarget,
}

#[allow(clippy::too_many_arguments)]
fn draw_button_row(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    clip: Rect,
    x: f32,
    max_w: f32,
    y: f32,
    buttons: Vec<ButtonSpec>,
    out: &mut DrawOutput,
) -> f32 {
    if buttons.is_empty() {
        return y;
    }
    let font = Font::ui(fonts.ui_small);
    let btn_h = 26.0;
    let gap = 8.0;
    let mut cx = x;
    let mut cy = y;
    for btn in buttons {
        let bw = (frame.measure(font, &btn.label) + 22.0).clamp(64.0, max_w.max(64.0));
        if cx > x && cx + bw > x + max_w {
            cx = x;
            cy += btn_h + 6.0;
        }
        let rect = Rect::new(cx, cy, bw, btn_h);
        draw_pill_button(
            frame,
            p,
            fonts,
            rect,
            &btn.label,
            btn.primary,
            state.hover,
            clip,
        );
        push_hit(out, rect, clip, btn.target);
        cx += bw + gap;
    }
    cy + btn_h
}

#[allow(clippy::too_many_arguments)]
fn draw_wrapped_text(
    frame: &mut Frame<'_>,
    fonts: ShellFonts,
    x: f32,
    w: f32,
    y: &mut f32,
    text: &str,
    color: Color,
    bold: bool,
    line_h: f32,
    clip: Rect,
) {
    if text.is_empty() {
        return;
    }
    let font = if bold {
        Font::ui(fonts.ui_small).bold()
    } else {
        Font::ui(fonts.ui_small)
    };
    for line in wrap_lines(frame, text, fonts.ui_small, w.max(1.0)) {
        let band = Rect::new(x, *y, w.max(0.0), line_h);
        frame.text(
            font,
            (band.x, fonts.ui_baseline(band, fonts.ui_small)),
            &line,
            color,
            band.intersect(clip),
        );
        *y += line_h;
    }
}

pub(super) fn dashboard(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    out: &mut DrawOutput,
) {
    let body = state.layout.main.inset(18., 14.);
    let mut y = body.y - state.main_scroll;
    let group = |i: &BotItemRecord| {
        if i.status != BotItemStatus::Open {
            4
        } else {
            match i.kind {
                BotItemKind::Merge => 0,
                BotItemKind::Plan => 1,
                BotItemKind::Task => 2,
                BotItemKind::Review => 3,
            }
        }
    };
    let names = [
        t!("ade-delivery-tab-merge"),
        t!("ade-delivery-tab-plan"),
        t!("ade-delivery-tab-dev"),
        t!("ade-delivery-tab-review"),
        t!("ade-delivery-tab-done"),
    ];
    let mut counts = [0; 5];
    for i in state.delivery_items {
        counts[group(i)] += 1;
    }

    // Header summary
    let title_band = Rect::new(body.x, y, body.w, 24.0);
    frame.text(
        Font::ui(fonts.ui).bold(),
        (title_band.x, fonts.ui_baseline(title_band, fonts.ui)),
        t!("ade-delivery-title"),
        p.text,
        body,
    );
    y += 28.0;

    let mut bx = body.x;
    let badge_h = 22.0;
    for (label, color) in [
        (
            t!("ade-delivery-count-pending", count = counts[0] + counts[1]),
            p.warning,
        ),
        (t!("ade-delivery-count-dev", count = counts[2]), p.text_muted),
        (t!("ade-delivery-count-review", count = counts[3]), p.accent),
        (
            t!("ade-delivery-count-done", count = counts[4]),
            p.text_muted,
        ),
    ] {
        let bw = frame.measure(Font::ui(fonts.ui_small), &label) + 14.0;
        if bx > body.x && bx + bw > body.right() {
            bx = body.x;
            y += badge_h + 6.0;
        }
        draw_badge(
            frame,
            fonts,
            bx,
            y,
            badge_h,
            &label,
            color,
            p.group_bg,
            color.alpha(0.35),
            body,
        );
        bx += bw + 8.0;
    }
    if state.delivering {
        let label = t!("ade-delivery-running");
        let bw = frame.measure(Font::ui(fonts.ui_small), label) + 14.0;
        if bx > body.x && bx + bw > body.right() {
            bx = body.x;
            y += badge_h + 6.0;
        }
        draw_badge(
            frame,
            fonts,
            bx,
            y,
            badge_h,
            label,
            p.text_on_accent,
            p.accent_fill,
            p.accent_fill,
            body,
        );
    }
    y += badge_h + 14.0;

    // Empty hint when no items exist
    if state.delivery_items.is_empty() {
        let empty = Rect::new(body.x, y, body.w, 40.0);
        draw_surface(frame, empty, p.group_bg, p.border.alpha(0.3), RADIUS_ROW, body);
        frame.text(
            Font::ui(fonts.ui_small),
            (empty.x + 12.0, fonts.ui_baseline(empty, fonts.ui_small)),
            t!("ade-delivery-empty"),
            p.text_dim,
            body,
        );
        y = empty.bottom() + 14.0;
    }

    for (g, name) in names.iter().enumerate() {
        if counts[g] == 0 {
            continue;
        }
        let sec = Rect::new(body.x, y, body.w, 22.0);
        frame.text(
            Font::ui(fonts.ui_small).bold(),
            (sec.x + 2.0, fonts.ui_baseline(sec, fonts.ui_small)),
            &format!("{name}  ·  {}", counts[g]),
            p.text_muted,
            body,
        );
        y += 26.0;

        for i in state.delivery_items.iter().filter(|i| group(i) == g) {
            let pad = 12.0;
            let inner_w = (body.w - pad * 2.0).max(1.0);
            let from_name = bot_display_name(state, &i.from_bot);
            let to_name = bot_display_name(state, &i.to_bot);
            let title_text = format!("{from_name} → {to_name}  ·  {}", i.title);
            let ticket = winc_ade_runtime::delivery::Ticket::read(i);
            let dismissed_reason = ticket
                .as_ref()
                .and_then(|_| state.ledger.dismissed.get(&i.id))
                .map(String::as_str);
            let progress = ticket
                .as_ref()
                .map(|_| state.ledger.entries.get(&i.id).cloned().unwrap_or_default());

            // Pre-measure card height so the card surface frames all lines & buttons cleanly.
            let mut h = pad;
            let badge_w = ticket
                .as_ref()
                .map(|t| {
                    let (label, _) = risk_badge(&t.proof.risk, p);
                    frame.measure(Font::ui(fonts.ui_small), label) + 22.0
                })
                .unwrap_or(0.0);
            let title_lines = wrap_lines(frame, &title_text, fonts.ui_small, (inner_w - badge_w).max(40.0));
            h += (title_lines.len().max(1) as f32 * 19.0).max(22.0) + 4.0;

            let mut meta_lines = Vec::new();
            let mut evidence_lines = Vec::new();
            let mut hint_lines = Vec::new();
            if let Some(t) = ticket.as_ref() {
                let meta = t!(
                    "ade-delivery-card-meta",
                    from = t.source.as_str(),
                    to = t.target.as_str(),
                    branch = short_sha(&t.proof.sha),
                    review = t.review.as_str(),
                );
                meta_lines = wrap_lines(frame, &meta, fonts.ui_small, inner_w);
                h += meta_lines.len() as f32 * 17.0;
                let repo = t.repo.display().to_string();
                let repo_lines = wrap_lines(frame, &repo, fonts.ui_small, inner_w);
                h += repo_lines.len() as f32 * 17.0;
                if !t.proof.evidence.trim().is_empty() {
                    evidence_lines = wrap_lines(frame, &t.proof.evidence, fonts.ui_small, inner_w);
                    h += 4.0 + evidence_lines.len() as f32 * 17.0;
                }
                // Status chips row
                h += 8.0 + 20.0;
                if let Some(pr) = progress.as_ref()
                    && !pr.error.trim().is_empty()
                {
                    let err_lines = wrap_lines(frame, &pr.error, fonts.ui_small, (inner_w - 16.0).max(40.0));
                    h += 6.0 + err_lines.len() as f32 * 17.0 + 10.0;
                }
                if let Some(reason) = dismissed_reason {
                    let note = t!("ade-delivery-archived-note", reason = reason);
                    hint_lines = wrap_lines(frame, &note, fonts.ui_small, inner_w);
                    h += 6.0 + hint_lines.len() as f32 * 17.0;
                } else if !state.delivering
                    && g == 0
                    && !state.ledger.accepted.contains_key(&i.id)
                {
                    let hint = if i.from_bot == i.to_bot {
                        t!("ade-delivery-hint-self-review")
                    } else {
                        t!("ade-delivery-hint-independent-review")
                    };
                    hint_lines = wrap_lines(frame, hint, fonts.ui_small, inner_w);
                    h += 6.0 + hint_lines.len() as f32 * 17.0;
                }
            } else if g == 1 && !i.note.trim().is_empty() {
                evidence_lines = wrap_lines(frame, &i.note, fonts.ui_small, inner_w);
                h += 2.0 + evidence_lines.len() as f32 * 17.0;
            }

            let mut buttons = Vec::new();
            if ticket.is_some() {
                if dismissed_reason.is_some() {
                    if !state.delivering {
                        buttons.push(ButtonSpec {
                            label: t!("ade-delivery-action-restore").into(),
                            primary: false,
                            target: HitTarget::RestoreDelivery(i.id.clone()),
                        });
                    }
                } else {
                    let pr = progress.as_ref().unwrap();
                    if g == 0 && !state.delivering && !state.ledger.accepted.contains_key(&i.id) {
                        let label = if i.from_bot == i.to_bot {
                            t!("ade-delivery-action-self-approve")
                        } else {
                            t!("ade-delivery-action-approve")
                        };
                        buttons.push(ButtonSpec {
                            label: label.into(),
                            primary: true,
                            target: HitTarget::AcceptDelivery(i.id.clone(), i.version),
                        });
                    } else if g == 0 && (!pr.pushed || !pr.error.is_empty()) && !state.delivering {
                        buttons.push(ButtonSpec {
                            label: if pr.merged {
                                t!("ade-delivery-action-retry-retest")
                            } else {
                                t!("ade-delivery-action-merge-verify")
                            }
                            .into(),
                            primary: false,
                            target: HitTarget::Deliver(i.id.clone(), i.version, Some(false)),
                        });
                        buttons.push(ButtonSpec {
                            label: if pr.merged {
                                t!("ade-delivery-action-push-origin")
                            } else {
                                t!("ade-delivery-action-merge-retest-push")
                            }
                            .into(),
                            primary: true,
                            target: HitTarget::Deliver(i.id.clone(), i.version, Some(true)),
                        });
                    }
                    if g == 0 && !state.delivering {
                        buttons.push(ButtonSpec {
                            label: t!("ade-delivery-action-archive").into(),
                            primary: false,
                            target: HitTarget::DismissDelivery(i.id.clone(), i.version),
                        });
                    }
                }
                if i.worktree.is_some() && dismissed_reason.is_none() {
                    buttons.push(ButtonSpec {
                        label: t!("ade-delivery-action-view-diff").into(),
                        primary: false,
                        target: HitTarget::DeliveryDiff(i.id.clone()),
                    });
                }
            } else if g == 1 {
                buttons.push(ButtonSpec {
                    label: t!("ade-delivery-action-confirm-plan").into(),
                    primary: true,
                    target: HitTarget::ApprovePlan(i.id.clone(), i.version),
                });
            }
            buttons.push(ButtonSpec {
                label: t!("ade-delivery-action-view-details").into(),
                primary: false,
                target: HitTarget::ShowBotItem(i.id.clone()),
            });

            // Simulate button wrapping height
            let btn_h = 26.0;
            let gap = 8.0;
            let mut bx = 0.0_f32;
            let mut btn_rows = 1_usize;
            for b in &buttons {
                let bw = (frame.measure(Font::ui(fonts.ui_small), &b.label) + 22.0)
                    .clamp(64.0, inner_w.max(64.0));
                if bx > 0.0 && bx + bw > inner_w {
                    bx = 0.0;
                    btn_rows += 1;
                }
                bx += bw + gap;
            }
            h += 10.0 + btn_rows as f32 * btn_h + (btn_rows - 1) as f32 * 6.0 + pad;

            let card = Rect::new(body.x, y, body.w, h);
            let edge = if g <= 1 {
                p.warning.alpha(0.45)
            } else {
                p.border.alpha(0.35)
            };
            draw_surface(frame, card, p.group_bg, edge, RADIUS_TAB, body);

            let mut cy = card.y + pad;
            let cx = card.x + pad;

            // Risk badge on top-right for merge tickets
            if let Some(t) = ticket.as_ref() {
                let (label, color) = risk_badge(&t.proof.risk, p);
                let rw = frame.measure(Font::ui(fonts.ui_small), label) + 14.0;
                draw_badge(
                    frame,
                    fonts,
                    card.right() - pad - rw,
                    cy,
                    20.0,
                    label,
                    color,
                    color.alpha(0.12),
                    color.alpha(0.45),
                    body,
                );
            }
            for line in &title_lines {
                let band = Rect::new(cx, cy, (inner_w - badge_w).max(40.0), 19.0);
                frame.text(
                    Font::ui(fonts.ui_small).bold(),
                    (band.x, fonts.ui_baseline(band, fonts.ui_small)),
                    line,
                    p.text,
                    band.intersect(body),
                );
                cy += 19.0;
            }
            cy += 4.0;

            if let Some(t) = ticket.as_ref() {
                for line in &meta_lines {
                    let band = Rect::new(cx, cy, inner_w, 17.0);
                    frame.text(
                        Font::ui(fonts.ui_small),
                        (band.x, fonts.ui_baseline(band, fonts.ui_small)),
                        line,
                        p.text_muted,
                        band.intersect(body),
                    );
                    cy += 17.0;
                }
                draw_wrapped_text(
                    frame,
                    fonts,
                    cx,
                    inner_w,
                    &mut cy,
                    &t.repo.display().to_string(),
                    p.text_dim,
                    false,
                    17.0,
                    body,
                );
                if !evidence_lines.is_empty() {
                    cy += 4.0;
                    for line in &evidence_lines {
                        let band = Rect::new(cx, cy, inner_w, 17.0);
                        frame.text(
                            Font::ui(fonts.ui_small),
                            (band.x, fonts.ui_baseline(band, fonts.ui_small)),
                            line,
                            p.text_muted,
                            band.intersect(body),
                        );
                        cy += 17.0;
                    }
                }
                cy += 8.0;
                let pr = progress.as_ref().unwrap();
                let mut sx = cx;
                if dismissed_reason.is_some() {
                    draw_badge(
                        frame,
                        fonts,
                        sx,
                        cy,
                        20.0,
                        t!("ade-delivery-archived"),
                        p.text_muted,
                        p.editor_bg,
                        p.border.alpha(0.4),
                        body,
                    );
                } else {
                    for (ok, yes, no) in [
                        (
                            pr.merged,
                            t!("ade-delivery-merged-yes"),
                            t!("ade-delivery-merged-no"),
                        ),
                        (
                            pr.tested,
                            t!("ade-delivery-tested-yes"),
                            t!("ade-delivery-tested-no"),
                        ),
                        (
                            pr.pushed,
                            t!("ade-delivery-pushed-yes"),
                            t!("ade-delivery-pushed-no"),
                        ),
                    ] {
                        let label = if ok { yes } else { no };
                        let color = if ok { p.accent } else { p.text_dim };
                        let w = draw_badge(
                            frame,
                            fonts,
                            sx,
                            cy,
                            20.0,
                            label,
                            color,
                            if ok {
                                p.accent.alpha(0.12)
                            } else {
                                p.editor_bg
                            },
                            if ok {
                                p.accent.alpha(0.4)
                            } else {
                                p.border.alpha(0.28)
                            },
                            body,
                        );
                        sx += w + 6.0;
                    }
                }
                cy += 20.0;
                if !pr.error.trim().is_empty() {
                    cy += 6.0;
                    let err_lines = wrap_lines(
                        frame,
                        &pr.error,
                        fonts.ui_small,
                        (inner_w - 16.0).max(40.0),
                    );
                    let err_h = err_lines.len() as f32 * 17.0 + 10.0;
                    let err_box = Rect::new(cx, cy, inner_w, err_h);
                    draw_surface(
                        frame,
                        err_box,
                        p.error.alpha(0.10),
                        p.error.alpha(0.38),
                        RADIUS_ROW,
                        body,
                    );
                    let mut ey = err_box.y + 5.0;
                    for line in &err_lines {
                        let band = Rect::new(err_box.x + 8.0, ey, (inner_w - 16.0).max(0.0), 17.0);
                        frame.text(
                            Font::ui(fonts.ui_small),
                            (band.x, fonts.ui_baseline(band, fonts.ui_small)),
                            line,
                            p.error,
                            band.intersect(body),
                        );
                        ey += 17.0;
                    }
                    cy = err_box.bottom();
                }
                if !hint_lines.is_empty() {
                    cy += 6.0;
                    for line in &hint_lines {
                        let band = Rect::new(cx, cy, inner_w, 17.0);
                        frame.text(
                            Font::ui(fonts.ui_small),
                            (band.x, fonts.ui_baseline(band, fonts.ui_small)),
                            line,
                            p.text_dim,
                            band.intersect(body),
                        );
                        cy += 17.0;
                    }
                }
            } else if g == 1 && !evidence_lines.is_empty() {
                cy += 2.0;
                for line in &evidence_lines {
                    let band = Rect::new(cx, cy, inner_w, 17.0);
                    frame.text(
                        Font::ui(fonts.ui_small),
                        (band.x, fonts.ui_baseline(band, fonts.ui_small)),
                        line,
                        p.text_muted,
                        band.intersect(body),
                    );
                    cy += 17.0;
                }
            }

            cy += 10.0;
            let _ = draw_button_row(frame, p, fonts, state, body, cx, inner_w, cy, buttons, out);
            y = card.bottom() + 10.0;
        }
        y += 6.0;
    }

    // Global delivery settings as toggle buttons
    let sec = Rect::new(body.x, y, body.w, 22.0);
    frame.text(
        Font::ui(fonts.ui_small).bold(),
        (sec.x + 2.0, fonts.ui_baseline(sec, fonts.ui_small)),
        t!("ade-delivery-settings-title"),
        p.text_muted,
        body,
    );
    y += 26.0;
    let setting_buttons = [
        t!("ade-delivery-toggle-auto-merge"),
        t!("ade-delivery-toggle-auto-push"),
        t!("ade-delivery-toggle-retest"),
        t!("ade-delivery-toggle-external-detect"),
        t!("ade-delivery-toggle-bot-badge"),
    ]
    .iter()
    .enumerate()
    .map(|(n, label)| {
        let on = state.ledger.settings.0[n];
        ButtonSpec {
            label: format!("{} {label}", if on { "✓" } else { "○" }),
            primary: on,
            target: HitTarget::DeliverySetting(n),
        }
    })
    .collect();
    let end_y = draw_button_row(
        frame,
        p,
        fonts,
        state,
        body,
        body.x,
        body.w,
        y,
        setting_buttons,
        out,
    );
    out.main_max_scroll = (end_y + state.main_scroll - body.bottom()).max(0.);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overview_uses_scoped_timestamped_evidence_and_enabled_schedules() {
        let schedules: Vec<_> = ["later", "earlier", "paused", "unknown"]
            .into_iter()
            .map(|id| ScheduleRecord {
                id: id.into(),
                title: id.into(),
                prompt: String::new(),
                expr: "@every 1h".into(),
                enabled: id != "paused",
                missed_policy: Default::default(),
            })
            .collect();
        let mut runs = BTreeMap::new();
        for (bot, id, next, last) in [
            ("a", "later", Some(200), Some(50)),
            ("a", "earlier", Some(100), Some(75)),
            ("a", "paused", Some(90), None),
            ("b", "unknown", Some(10), Some(500)),
        ] {
            runs.insert(
                schedule_run_key(bot, id),
                ScheduleRunState {
                    next_run_at: next,
                    last_run_at: last,
                    last_status: Some("ok".into()),
                },
            );
        }
        let item = BotItemRecord {
            id: "received".into(),
            from_bot: "b".into(),
            to_bot: "a".into(),
            worktree: None,
            branch: None,
            kind: BotItemKind::Review,
            status: BotItemStatus::Open,
            title: "received task".into(),
            verdict: None,
            note: String::new(),
            version: 1,
            created_at: 0,
            updated_at: 0,
        };
        let panel = BotPanelState {
            schedules: &schedules,
            schedule_runs: &runs,
            active_bot_id: Some("a"),
            active_bot_name: None,
            tab: BotPanelTab::Overview,
            scroll: 0.0,
            focus: None,
            show_done: false,
            inline_action: None,
            items: crate::BotItemGroups {
                received: vec![&item],
                ..Default::default()
            },
            sessions: Vec::new(),
            dispatches: Vec::new(),
            total_open_items: 1,
            files: &[],
            tree: &Default::default(),
            file_preview: None,
        };
        let next = scheduled_next(&panel);
        assert_eq!(
            next.iter()
                .map(|(s, at)| (s.id.as_str(), *at))
                .collect::<Vec<_>>(),
            vec![("earlier", 100), ("later", 200)]
        );
        let recent = activities(&panel);
        assert_eq!(
            recent.iter().map(|r| r.at).collect::<Vec<_>>(),
            vec![75, 50]
        );
        assert!(
            recent
                .iter()
                .all(|r| matches!(r.target, HitTarget::ShowBotSchedule(_)))
        );
        assert!(
            panel.sessions.iter().all(|s| !s.waiting),
            "received Open Items are not human approval requests"
        );
    }
}
