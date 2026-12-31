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
            label: format!("任务 · {}", item.title),
            target: HitTarget::ShowBotItem(item.id.clone()),
        });
    }
    for dispatch in &panel.dispatches {
        rows.push(Activity {
            at: dispatch.updated_at,
            label: format!(
                "派工 · {} · {}",
                dispatch.branch,
                dispatch_status_label(dispatch.status)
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
                    label: format!(
                        "计划 · {} · {}",
                        schedule.title,
                        run.last_status.as_deref().unwrap_or("已执行")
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
        &format!("本人待决 {n} · 交付总览与设置 →"),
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
        "等待主人处理"
    } else if !running.is_empty() || !dispatches.is_empty() {
        "正在推进"
    } else if panel.sessions.iter().any(|s| s.failed) {
        "存在失败会话"
    } else {
        "当前空闲"
    };
    overview_row(
        frame,
        p,
        fonts,
        state,
        body,
        &mut y,
        &format!("当前状态 · {status}"),
        None,
        out,
    );

    y = draw_bot_panel_section_header(frame, p, fonts, body, y, "需要主人处理", waiting.len());
    if waiting.is_empty() {
        overview_row(
            frame,
            p,
            fonts,
            state,
            body,
            &mut y,
            "暂无关联的人工审批或问询",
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
        "Bot 收到的任务",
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
            "暂无 Open Items",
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
        "正在推进",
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
            "暂无运行中的会话或派工",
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
    y = draw_bot_panel_section_header(frame, p, fonts, body, y, "接下来 · 已安排", next.len());
    if next.is_empty() {
        overview_row(
            frame,
            p,
            fonts,
            state,
            body,
            &mut y,
            "暂无已安排下一步",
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
    y = draw_bot_panel_section_header(frame, p, fonts, body, y, "最近动态", recent.len());
    if recent.is_empty() {
        overview_row(
            frame,
            p,
            fonts,
            state,
            body,
            &mut y,
            "暂无带时间戳的动态",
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
        "查看 Bot 文件",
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

pub(super) fn pending(i: &BotItemRecord) -> bool {
    i.status == BotItemStatus::Open && matches!(i.kind, BotItemKind::Plan | BotItemKind::Merge)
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
    let mut row = |s: String, t| overview_row(frame, p, fonts, state, body, &mut y, &s, t, out);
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
    let names = ["待合入", "方案确认", "开发中", "审查中", "最近完成"];
    let mut counts = [0; 5];
    for i in state.delivery_items {
        counts[group(i)] += 1
    }
    row(
        format!(
            "交付总览   ·   需要主人处理 {}     开发中 {}     审查中 {}     完成 {}",
            counts[0] + counts[1],
            counts[2],
            counts[3],
            counts[4]
        ),
        None,
    );
    if state.delivering {
        row("正在执行交付…".into(), None)
    }
    for (g, name) in names.iter().enumerate() {
        if counts[g] == 0 {
            continue;
        }
        row(format!("{name}   {}", counts[g]), None);
        for i in state.delivery_items.iter().filter(|i| group(i) == g) {
            row(
                format!(
                    "{} → {}   ·   {}   ·   查看详情",
                    i.from_bot, i.to_bot, i.title
                ),
                Some(HitTarget::ShowBotItem(i.id.clone())),
            );
            if let Some(t) = winc_ade_runtime::delivery::Ticket::read(i) {
                row(
                    format!(
                        "{}   {} → {}   ·   {}   ·   {}\n验收单声明编译、测试与审查通过 · {}   {}",
                        t.repo.display(),
                        t.source,
                        t.target,
                        t.proof.risk,
                        t.proof.sha,
                        t.review,
                        t.proof.evidence
                    ),
                    None,
                );
                let progress = state.ledger.entries.get(&i.id).cloned().unwrap_or_default();
                row(
                    format!(
                        "已合入 {}   复测 {}   已推送 {}   {}",
                        progress.merged, progress.tested, progress.pushed, progress.error
                    ),
                    None,
                );
                if i.worktree.is_some() {
                    row(
                        "查看变更工作树 →".into(),
                        Some(HitTarget::DeliveryDiff(i.id.clone())),
                    )
                }
                if !state.delivering && !state.ledger.accepted.contains_key(&i.id) {
                    let label = if i.from_bot == i.to_bot {
                        "架构师自审通过"
                    } else {
                        "架构师验收并确认已核实独立审查"
                    };
                    row(
                        format!(
                            "待人工决策 · {label} · 允许运行 Cargo 验证（低风险按设置自动合入/推送）"
                        ),
                        Some(HitTarget::AcceptDelivery(i.id.clone(), i.version)),
                    );
                } else if (!progress.pushed || !progress.error.is_empty()) && !state.delivering {
                    for push in [false, true] {
                        row(
                            if progress.merged && !push {
                                "重试复测"
                            } else if push {
                                "确认合入、复测并推送 origin"
                            } else {
                                "确认合入（允许运行 Cargo 验证）"
                            }
                            .into(),
                            Some(HitTarget::Deliver(i.id.clone(), i.version, Some(push))),
                        )
                    }
                }
            } else if g == 1 {
                row(i.note.clone(), None);
                row(
                    "确认实施".into(),
                    Some(HitTarget::ApprovePlan(i.id.clone(), i.version)),
                )
            }
        }
    }
    row("全局交付设置".into(), None);
    for (n, label) in [
        "低风险自动合入",
        "自动推送",
        "合入复测",
        "外部识别",
        "Bot 角标",
    ]
    .iter()
    .enumerate()
    {
        row(
            format!(
                "{}   {label}",
                if state.ledger.settings.0[n] {
                    "✓"
                } else {
                    "○"
                }
            ),
            Some(HitTarget::DeliverySetting(n)),
        )
    }
    out.main_max_scroll = (y + state.main_scroll - body.bottom()).max(0.);
}
