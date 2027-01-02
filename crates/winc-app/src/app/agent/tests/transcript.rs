use super::*;

#[test]
fn completion_notice_requires_a_running_turn_outside_the_focused_chat() {
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    let completed = Event::TurnEnded(turn.clone(), TurnStatus::Completed);
    assert!(panel.completion_notice(&completed, true).is_none());
    let notice = panel.completion_notice(&completed, false).unwrap();
    assert!(notice.body.contains(panel.session_title().unwrap()));
    assert_eq!(notice.workspace, panel.root.clone().unwrap());
    assert_eq!(notice.session, turn.session);
    assert_eq!(notice.backend, panel.backend);
    panel.show_tab(Tab::History);
    assert!(panel.completion_notice(&completed, true).is_some());
    assert!(
        panel
            .completion_notice(&Event::TurnEnded(turn, TurnStatus::Failed), false)
            .is_none()
    );
    panel.event(completed);
    let completed = Event::TurnEnded(
        panel.current().unwrap().finished.clone().unwrap(),
        TurnStatus::Completed,
    );
    assert!(panel.completion_notice(&completed, false).is_none());
}

#[test]
fn attention_notice_fires_for_new_approval_and_input_outside_focused_chat() {
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    let title = panel.session_title().unwrap().to_owned();
    let make_approval = || {
        Event::Approval(Approval {
            id: 42,
            turn: turn.clone(),
            item: "cmd".into(),
            kind: winc_agent::ApprovalKind::Command,
            details: "cargo test".into(),
            command: None,
            reviewable: true,
            decisions: vec![ApprovalDecision::Accept, ApprovalDecision::Decline],
        })
    };
    let approval = make_approval();
    assert!(panel.attention_notice(&approval, true).is_none());
    let notice = panel.attention_notice(&approval, false).unwrap();
    assert_eq!(notice.kind, AgentNotificationKind::Approval);
    assert_eq!(notice.workspace, panel.root.clone().unwrap());
    assert_eq!(notice.session, turn.session);
    assert_eq!(notice.backend, panel.backend);
    assert!(notice.body.contains(panel.backend.name()));
    assert!(notice.body.contains(&title));
    assert!(notice.body.contains(t!("agent-approve-command")));

    // Hidden panel or non-Chat tab still notifies even when pane_focused is true.
    panel.show_tab(Tab::History);
    assert!(panel.attention_notice(&approval, true).is_some());
    panel.show_tab(Tab::Chat);
    panel.shown = false;
    assert!(panel.attention_notice(&approval, true).is_some());
    panel.shown = true;

    // Already-recorded approval IDs are ignored so updates do not re-notify.
    panel.event(make_approval());
    assert!(panel.attention_notice(&approval, false).is_none());

    let make_elicit = || {
        Event::Elicitation(Elicitation {
            id: 99,
            session: turn.session.clone(),
            message: "Choose one".into(),
            fields: Vec::new(),
        })
    };
    let elicit = make_elicit();
    assert!(panel.attention_notice(&elicit, true).is_none());
    let notice = panel.attention_notice(&elicit, false).unwrap();
    assert_eq!(notice.kind, AgentNotificationKind::Input);
    assert!(notice.body.contains(panel.backend.name()));
    assert!(notice.body.contains(&title));
    panel.follow_up = Some(turn.session.clone());
    assert!(panel.attention_notice(&elicit, false).is_none());
    assert!(panel.attention_notice(&approval, false).is_none());
    panel.follow_up = None;
    panel.event(make_elicit());
    assert!(panel.attention_notice(&elicit, false).is_none());
}

#[test]
fn sidebar_title_uses_the_first_message_until_the_session_is_named() {
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.current_mut().unwrap().session.title.clear();
    let entry = |text: &str| Item {
        id: text.into(),
        kind: ItemKind::User,
        text: text.into(),
        output: String::new(),
        status: String::new(),
        files: Vec::new(),
        file_stats: Vec::new(),
        cwd: None,
        exit_code: None,
        duration_ms: None,
    };
    panel.event(Event::Item(
        turn.clone(),
        entry("\n First question\nDetails"),
        true,
    ));
    panel.event(Event::Item(turn.clone(), entry("Follow-up"), true));
    assert_eq!(panel.session_title(), Some("First question"));
    panel.event(Event::SessionTitle(
        turn.session,
        Some("Named session".into()),
    ));
    assert_eq!(panel.session_title(), Some("Named session"));
}

#[test]
fn direct_reply_does_not_collapse_an_empty_process() {
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(true);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.event(Event::Item(
        turn.clone(),
        Item {
            id: "progress".into(),
            kind: ItemKind::Commentary,
            text: String::new(),
            output: String::new(),
            status: String::new(),
            files: Vec::new(),
            file_stats: Vec::new(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
        },
        false,
    ));
    paint(&mut app);
    let panel = app.agent.as_mut().unwrap();
    assert!(
        panel.transcript().unwrap().cards[0]
            .process_summary
            .is_none()
    );

    panel.event(Event::Delta(
        turn.clone(),
        "final".into(),
        DeltaKind::Message,
        "Finished".into(),
    ));
    panel.event(Event::TurnEnded(turn, TurnStatus::Completed));
    paint(&mut app);
    let chat = app.agent.as_mut().unwrap().transcript().unwrap();
    assert!(!chat.process_animating);
    assert_eq!(chat.cards[0].display_height(), 0.0);
    assert_eq!(chat.cards[1].item.kind, ItemKind::Message);
    assert!(chat.cards[1].display_height() > 0.0);
}

#[test]
fn commentary_without_execution_has_no_process_summary() {
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.event(Event::Delta(
        turn.clone(),
        "commentary".into(),
        DeltaKind::Commentary,
        "A quick note.".into(),
    ));
    panel.event(Event::Delta(
        turn.clone(),
        "final".into(),
        DeltaKind::Message,
        "The final answer.".into(),
    ));
    panel.event(Event::TurnEnded(turn, TurnStatus::Completed));
    paint(&mut app);
    let panel = app.agent.as_mut().unwrap();
    assert!(
        !panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::ToggleProcess(_)))
    );
    let chat = panel.transcript().unwrap();
    assert_eq!(chat.cards[0].item.kind, ItemKind::Commentary);
    assert_eq!(chat.cards[1].item.kind, ItemKind::Message);
    assert!(chat.cards.iter().all(|card| card.display_height() > 0.0));
}

#[test]
fn markdown_table_scrolls_with_horizontal_wheel_and_thumb_drag() {
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    let header = format!("|{}\n", " Long column heading |".repeat(12));
    let separator = format!("|{}\n", " --- |".repeat(12));
    let row = format!("|{}\n", " Value |".repeat(12));
    panel.event(Event::Delta(
        turn.clone(),
        "table".into(),
        DeltaKind::Message,
        format!("{header}{separator}{row}"),
    ));
    panel.event(Event::TurnEnded(turn, TurnStatus::Completed));
    let thumb = |app: &mut App| {
        paint(app);
        let panel = app.agent.as_ref().unwrap();
        panel
            .hits
            .iter()
            .find_map(|(rect, hit)| matches!(hit, Hit::DragTableScrollbar(..)).then_some(*rect))
            .expect("wide table has a draggable thumb")
    };
    let initial = thumb(&mut app);
    let table = app.agent.as_ref().unwrap().table_hits[0].0;
    let point = (table.x + 5.0, table.y + 5.0);
    app.pointer.mouse = point;
    use winit::event::{MouseScrollDelta, TouchPhase};
    let pixel = |x, y| MouseScrollDelta::PixelDelta(winit::dpi::PhysicalPosition::new(x, y));
    app.on_wheel_event(pixel(-60.0, 0.0), TouchPhase::Started);
    app.on_wheel_event(pixel(-40.0, 80.0), TouchPhase::Moved);
    let scrolled = thumb(&mut app);
    assert!(scrolled.x > initial.x);
    app.on_wheel_event(pixel(-20.0, 80.0), TouchPhase::Started);
    assert_eq!(thumb(&mut app).x, scrolled.x);

    let x = scrolled.x + scrolled.w / 2.0;
    let y = scrolled.y + scrolled.h / 2.0;
    assert!(app.agent_click(x, y));
    app.on_mouse_move(x + 12.0, y);
    assert!(thumb(&mut app).x > scrolled.x);
}

#[test]
fn completed_process_reduces_its_height_without_shrinking_the_summary() {
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(true);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.event(Event::Delta(
        turn.clone(),
        "progress".into(),
        DeltaKind::Commentary,
        "Checking the files".into(),
    ));
    panel.event(Event::Delta(
        turn.clone(),
        "tool".into(),
        DeltaKind::Output,
        "Tool output".into(),
    ));
    paint(&mut app);
    let panel = app.agent.as_mut().unwrap();
    let chat = panel.transcript().unwrap();
    chat.layout_processes(true, true);
    assert_eq!(
        chat.cards[0].display_height(),
        PROCESS_ROW + chat.cards[0].height
    );

    panel.event(Event::TurnEnded(turn, TurnStatus::Completed));
    let chat = panel.transcript().unwrap();
    chat.layout_processes(true, true);
    assert!(chat.process_animating);
    chat.cards[0].process_collapse = Some(super::super::animation::Clock::frozen(
        PROCESS_COLLAPSE / 2,
        PROCESS_COLLAPSE,
    ));
    chat.layout_processes(true, true);
    assert_eq!(
        chat.cards[0].display_height(),
        PROCESS_ROW + chat.cards[0].height / 2.0
    );

    chat.cards[0].process_collapse = Some(super::super::animation::Clock::frozen(
        PROCESS_COLLAPSE,
        PROCESS_COLLAPSE,
    ));
    chat.layout_processes(true, true);
    assert_eq!(chat.cards[0].display_height(), PROCESS_ROW);
    assert!(!chat.process_animating);
}

#[test]
fn execution_process_collapses_on_completion_and_can_be_reopened() {
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(false);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.event(Event::Delta(
        turn.clone(),
        "progress".into(),
        DeltaKind::Commentary,
        "Checking the files".into(),
    ));
    panel.event(Event::Delta(
        turn.clone(),
        "tool".into(),
        DeltaKind::Output,
        "Tool output".into(),
    ));
    let state = |app: &mut App| {
        paint(app);
        let panel = app.agent.as_mut().unwrap();
        let toggle = panel.hits.iter().find_map(|(rect, hit)| {
            matches!(hit, Hit::ToggleProcess(_))
                .then_some((rect.x + rect.w / 2.0, rect.y + rect.h / 2.0))
        });
        let chat = panel.transcript().unwrap();
        let summary = chat.cards[0].process_summary.unwrap();
        assert_eq!(summary.tools, 1);
        assert_eq!(chat.cards[1].display_height() > 0.0, summary.expanded);
        (summary.expanded, toggle.unwrap())
    };
    assert!(state(&mut app).0);
    app.config.agent_expand_process = Some(false);
    let (expanded, (x, y)) = state(&mut app);
    assert!(!expanded);
    assert!(app.agent_click(x, y));
    assert!(state(&mut app).0);

    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::Delta(
        turn.clone(),
        "final".into(),
        DeltaKind::Message,
        "Finished".into(),
    ));
    assert!(state(&mut app).0);
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnEnded(turn, TurnStatus::Completed));
    let (expanded, (x, y)) = state(&mut app);
    assert!(!expanded);
    let panel = app.agent.as_mut().unwrap();
    let chat = panel.transcript().unwrap();
    assert!(chat.cards[0].turn_elapsed.is_some());
    assert!(!chat.cards[2].process_hidden);
    assert!(app.agent_click(x, y));
    assert!(state(&mut app).0);
}

#[test]
fn turn_timer_ticks_until_completion_without_restarting_on_duplicate_start() {
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    assert!(panel.turn_elapsed().is_none());
    panel.event(Event::TurnStarted(None, turn.clone()));
    let start = Instant::now() - Duration::from_secs(7);
    panel.current_mut().unwrap().timing = Some(TurnTiming::Running(start));
    panel.event(Event::TurnStarted(Some(42), turn.clone()));
    assert!(panel.turn_elapsed().unwrap() >= Duration::from_secs(7));
    assert_eq!(
        app.agent_timer_tick(start + Duration::from_secs(7)),
        Some(start + Duration::from_millis(7033))
    );
    assert_eq!(
        app.agent_timer_tick(start + Duration::from_secs(8)),
        Some(start + Duration::from_millis(8033))
    );

    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnEnded(turn, TurnStatus::Completed));
    assert!(matches!(
        panel.current().unwrap().timing,
        Some(TurnTiming::Finished(elapsed)) if elapsed >= Duration::from_secs(7)
    ));
    let quota_refresh = app.agent.as_ref().unwrap().rate_limits_refresh;
    assert_eq!(app.agent_timer_tick(Instant::now()), quota_refresh);
    assert!(app.agent.as_ref().unwrap().timer_wake.is_none());
}

#[test]
fn thinking_stays_visible_until_the_first_message_text() {
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    assert!(!panel.thinking());
    panel.event(Event::TurnStarted(None, turn.clone()));
    assert!(panel.thinking());

    for text in [" ", "Hello"] {
        panel.event(Event::Delta(
            turn.clone(),
            "message".into(),
            DeltaKind::Message,
            text.into(),
        ));
        assert_eq!(panel.thinking(), text.trim().is_empty());
    }

    panel.event(Event::TurnEnded(turn, TurnStatus::Completed));
    assert!(!panel.thinking());
}

#[test]
fn agent_running_layout_keeps_stop_above_the_composer() {
    let (mut app, turn) = test_panel(0);
    app.palette = Arc::clone(&app.appearance.themes.list(true)[0].palette);
    let panel = app.agent.as_mut().unwrap();
    panel.catalog.models.push(winc_agent::Model {
        id: "gpt-6.2-sol".into(),
        name: "GPT-6.2-Sol".into(),
        efforts: vec!["low".into()],
        default_effort: Some("low".into()),
        is_default: true,
    });
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.event(Event::Tokens(turn.clone(), 311_887, 82_938, Some(475_000)));
    let (_, fraction) = panel.token_summary().unwrap();
    assert_eq!(fraction, Some(82_938.0 / 475_000.0));
    for (id, kind, message, done) in [
        ("prompt", ItemKind::User, "整理 Codex 侧边栏的布局", true),
        (
            "response",
            ItemKind::Message,
            "我会调整模型选择、工具卡片和输入框的位置。",
            true,
        ),
        (
            "command",
            ItemKind::Command,
            "cargo test -p winc-app --lib agent",
            true,
        ),
        (
            "file",
            ItemKind::FileChange,
            "crates/winc-app/src/view/agent.rs",
            false,
        ),
    ] {
        let is_file = kind == ItemKind::FileChange;
        panel.event(Event::Item(
            turn.clone(),
            Item {
                id: id.into(),
                kind,
                text: message.into(),
                output: String::new(),
                status: if done { "completed" } else { "inProgress" }.into(),
                files: is_file
                    .then(|| PathBuf::from(message))
                    .into_iter()
                    .collect(),
                file_stats: is_file
                    .then_some(Some(LineChanges {
                        added: 42,
                        removed: 18,
                    }))
                    .into_iter()
                    .collect(),
                cwd: None,
                exit_code: None,
                duration_ms: None,
            },
            done,
        ));
    }
    panel.field.set_text("再确认一下窄侧栏的布局");
    for width in [240.0, 520.0] {
        app.agent.as_mut().unwrap().width = width;
        if std::env::var_os("WINC_SNAPSHOT_DIR").is_some() {
            crate::app::snapshot::shoot(&mut app, &format!("codex-running-{width}"));
        } else {
            paint(&mut app);
        }
        let panel = app.agent.as_ref().unwrap();
        let stop = panel
            .hits
            .iter()
            .find_map(|(rect, hit)| matches!(hit, Hit::Stop).then_some(rect))
            .unwrap();
        let send = panel
            .hits
            .iter()
            .find_map(|(rect, hit)| matches!(hit, Hit::Send).then_some(rect))
            .unwrap();
        assert!(panel.viewport.bottom() <= stop.y);
        assert!(stop.bottom() < panel.field.view.area.y);
        assert!(send.y >= panel.field.view.area.bottom());
    }
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnEnded(turn, TurnStatus::Completed));
    paint(&mut app);
    let panel = app.agent.as_ref().unwrap();
    assert!(panel.turn_elapsed().is_some());
    assert!(!panel.hits.iter().any(|(_, hit)| matches!(hit, Hit::Stop)));
}

#[test]
fn return_to_bottom_uses_the_rendered_end_of_a_long_message() {
    let (mut app, key) = test_panel(0);
    app.agent.as_mut().unwrap().event(Event::Delta(
        key,
        "long".into(),
        DeltaKind::Message,
        "- A line to scroll\n".repeat(300),
    ));
    paint(&mut app);
    let panel = app.agent.as_mut().unwrap();
    let height = panel.viewport.h;
    let chat = panel.transcript().unwrap();
    let (row, offset) = chat.bottom(height);
    assert_eq!(row, 0);
    assert!(offset > 120.0);
    chat.anchor = Some((chat.first, offset));
    chat.unread = true;
    paint(&mut app);
    let chat = app.agent.as_mut().unwrap().transcript().unwrap();
    assert!(chat.anchor.is_none());
    assert!(!chat.unread);
    let has_button = |app: &App| {
        app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::Follow))
    };
    assert!(!has_button(&app));

    let area = app.agent.as_ref().unwrap().viewport;
    assert!(app.scroll_agent(area.x + 5.0, area.y + 5.0, 0.0, -120.0));
    paint(&mut app);
    assert!(has_button(&app));
    assert!(app.scroll_agent(area.x + 5.0, area.y + 5.0, 0.0, 120.0));
    paint(&mut app);
    assert!(!has_button(&app));
}

#[test]
fn virtual_transcript_keeps_anchors_at_100_1000_and_10000_cards() {
    for size in [100, 1000, 10_000] {
        let (mut app, key) = test_panel(size);
        paint(&mut app);
        let panel = app.agent.as_mut().unwrap();
        let chat = panel.transcript().unwrap();
        assert_eq!(chat.cards.len(), size);
        assert!(
            chat.cards
                .iter()
                .filter(|card| card.layout.is_some())
                .count()
                < 40
        );
        panel.scroll_viewport(-210.0);
        paint(&mut app);
        let anchor = app
            .agent
            .as_mut()
            .unwrap()
            .transcript()
            .unwrap()
            .anchor
            .unwrap();
        let panel = app.agent.as_mut().unwrap();
        panel.event(Event::Delta(
            key,
            "new".into(),
            DeltaKind::Message,
            RICH.into(),
        ));
        paint(&mut app);
        let panel = app.agent.as_mut().unwrap();
        let chat = panel.transcript().unwrap();
        assert_eq!(chat.anchor, Some(anchor));
        assert!(chat.unread);
        for width in [280.0, 400.0, 600.0, 700.0] {
            app.agent.as_mut().unwrap().width = width;
            paint(&mut app);
            let panel = app.agent.as_mut().unwrap();
            assert_eq!(panel.transcript().unwrap().anchor.unwrap().0, anchor.0);
        }
        app.agent.as_mut().unwrap().transcript().unwrap().follow();
        paint(&mut app);
        let panel = app.agent.as_mut().unwrap();
        assert!(!panel.transcript().unwrap().unread);
        assert!(
            panel
                .hits
                .iter()
                .any(|(_, hit)| matches!(hit, Hit::CopyCode(_)))
        );
    }
}

#[test]
fn agent_rich_snapshot_and_selection() {
    let (mut app, key) = test_panel(0);
    app.agent.as_mut().unwrap().event(Event::Delta(
        key,
        "rich".into(),
        DeltaKind::Message,
        RICH.into(),
    ));
    for width in [280.0, 400.0, 600.0, 700.0] {
        app.agent.as_mut().unwrap().width = width;
        let panel = app.agent.as_mut().unwrap();
        panel.transcript().unwrap().anchor = Some((MAX_CARDS, 0.0));
        if std::env::var_os("WINC_SNAPSHOT_DIR").is_some() {
            crate::app::snapshot::shoot(&mut app, &format!("agent-{width}"));
        } else {
            paint(&mut app);
        }
        let panel = app.agent.as_mut().unwrap();
        let text_hit = panel
            .text_hits
            .iter()
            .find(|hit| hit.point.section == 0)
            .unwrap();
        let point = text_hit.point;
        let point_next = TextPoint {
            offset: point.offset + 2,
            ..point
        };
        let card = panel.transcript().unwrap().cards.front().unwrap();
        let selection = TextSelection {
            card: MAX_CARDS,
            anchor: point,
            head: point_next,
        };
        assert_eq!(
            card.layout.as_ref().unwrap().selected_text(selection),
            "项目"
        );
    }
}

#[test]
fn agent_text_double_and_triple_click_select_word_and_paragraph() {
    let (mut app, key) = test_panel(0);
    app.agent.as_mut().unwrap().event(Event::Delta(
        key,
        "clicks".into(),
        DeltaKind::Message,
        "alpha beta gamma".into(),
    ));
    paint(&mut app);
    let (x, y) = {
        let hit = app
            .agent
            .as_ref()
            .unwrap()
            .text_hits
            .iter()
            .find(|hit| hit.point.section == 0)
            .unwrap();
        let (start, end) = hit
            .words
            .iter()
            .copied()
            .find(|&(start, end)| end - start == 4)
            .unwrap();
        let local = start.saturating_sub(hit.point.offset);
        let length = end - start;
        (
            hit.x
                + hit.advances[..local].iter().sum::<f32>()
                + hit.advances[local..local + length].iter().sum::<f32>() / 2.0,
            hit.rect.y + hit.rect.h / 2.0,
        )
    };
    let selected_text = |app: &mut App| {
        let selection = app.agent.as_ref().unwrap().selection.unwrap();
        let card = app
            .agent
            .as_mut()
            .unwrap()
            .transcript()
            .unwrap()
            .cards
            .front()
            .unwrap();
        card.layout.as_ref().unwrap().selected_text(selection)
    };

    assert!(app.agent_click(x, y));
    assert!(app.agent_click(x, y));
    assert_eq!(selected_text(&mut app), "beta");

    assert!(app.agent_click(x, y));
    assert_eq!(selected_text(&mut app), "alpha beta gamma");
}

#[test]
#[ignore = "Release performance measurement"]
fn agent_transcript_release_benchmark() {
    fn rss() -> u64 {
        let output = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .unwrap_or_default()
    }
    fn cpu_seconds() -> f64 {
        let output = std::process::Command::new("ps")
            .args(["-o", "time=", "-p", &std::process::id().to_string()])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .split(':')
            .fold(0.0, |elapsed, field| {
                elapsed * 60.0 + field.parse().unwrap_or(0.0)
            })
    }
    fn median_ms(mut times: Vec<std::time::Duration>) -> f64 {
        times.sort_unstable();
        times[times.len() / 2].as_secs_f64() * 1000.0
    }
    let sizes = std::env::var("WINC_AGENT_BENCH_SIZE")
        .ok()
        .and_then(|value| value.parse().ok())
        .map_or_else(|| vec![100, 1000, 10_000], |size| vec![size]);
    for size in sizes {
        let idle = rss();
        let start = std::time::Instant::now();
        let (mut app, key) = test_panel(size);
        paint(&mut app);
        let setup = start.elapsed().as_secs_f64() * 1000.0;
        let visible_rss = rss();
        let mut scroll = Vec::new();
        let mut resize = Vec::new();
        let mut stream = Vec::new();
        for i in 0..60 {
            let start = std::time::Instant::now();
            app.agent.as_mut().unwrap().scroll_viewport(-32.0);
            paint(&mut app);
            scroll.push(start.elapsed());
            let start = std::time::Instant::now();
            app.agent.as_mut().unwrap().width = [280.0, 400.0, 600.0][i % 3];
            paint(&mut app);
            resize.push(start.elapsed());
        }
        app.agent.as_mut().unwrap().transcript().unwrap().follow();
        let cpu_start = cpu_seconds();
        let stream_start = std::time::Instant::now();
        for _ in 0..60 {
            let start = std::time::Instant::now();
            app.agent.as_mut().unwrap().event(Event::Delta(
                key.clone(),
                "stream".into(),
                DeltaKind::Message,
                format!("{RICH}\n\n"),
            ));
            paint(&mut app);
            stream.push(start.elapsed());
        }
        let cpu_ms = (cpu_seconds() - cpu_start) * 1000.0;
        let stream_wall_ms = stream_start.elapsed().as_secs_f64() * 1000.0;
        let retained = app
            .agent
            .as_mut()
            .unwrap()
            .transcript()
            .unwrap()
            .cards
            .len();
        println!(
            "agent size={size} retained={retained} setup_ms={setup:.3} idle_kib={idle} visible_kib={visible_rss} scroll_ms={:.3} resize_ms={:.3} stream_ms={:.3} stream_cpu_ms={cpu_ms:.3} stream_wall_ms={stream_wall_ms:.3} end_kib={}",
            median_ms(scroll),
            median_ms(resize),
            median_ms(stream),
            rss()
        );
    }
}

#[test]
fn large_stream_burst_buffers_and_drains_smoothly_preserving_copy_and_reconciliation() {
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(true);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    assert!(panel.thinking());

    let burst = "这是一段一次性大批量输出的中文与 English 文本。\n".repeat(40);
    panel.ingest_event(
        Event::Delta(turn.clone(), "m1".into(), DeltaKind::Message, burst.clone()),
        true,
    );
    // Thinking indicator hides immediately even before the first tick drains text.
    assert!(!panel.thinking());
    assert!(app.agent_animating());

    // First tick releases only a small slice, not the whole burst.
    let t0 = Instant::now();
    app.advance_agent_stream(t0);
    let revealed_1 = app
        .agent
        .as_mut()
        .unwrap()
        .transcript()
        .unwrap()
        .cards
        .front()
        .unwrap()
        .item
        .text
        .len();
    assert!(revealed_1 > 0 && revealed_1 < burst.len() / 5);
    assert!(app.agent_animating());

    // Copying mid-stream still yields the complete received text.
    {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        let card = chat.cards.front().unwrap();
        assert_eq!(chat.full_card_text(card), burst);
    }

    // Codex-style final Item completion reconciles without dumping the remaining buffer.
    app.agent.as_mut().unwrap().ingest_event(
        Event::Item(
            turn.clone(),
            Item {
                id: "m1".into(),
                kind: ItemKind::Message,
                text: burst.clone(),
                output: String::new(),
                status: "completed".into(),
                files: Vec::new(),
                file_stats: Vec::new(),
                cwd: None,
                exit_code: None,
                duration_ms: None,
            },
            true,
        ),
        true,
    );
    let after_item_len = app
        .agent
        .as_mut()
        .unwrap()
        .transcript()
        .unwrap()
        .cards
        .front()
        .unwrap()
        .item
        .text
        .len();
    assert_eq!(after_item_len, revealed_1);

    // TurnEnded lets the final Message keep draining smoothly.
    app.agent
        .as_mut()
        .unwrap()
        .ingest_event(Event::TurnEnded(turn, TurnStatus::Completed), true);
    assert!(app.agent_animating());

    // Advance frame by frame until completely drained.
    let mut now = t0;
    let mut ticks = 0;
    while app
        .agent
        .as_mut()
        .unwrap()
        .transcript()
        .unwrap()
        .has_stream_pending()
    {
        now += Duration::from_millis(16);
        app.advance_agent_stream(now);
        ticks += 1;
        assert!(ticks < 1200, "stream buffer should finish in bounded time");
    }
    assert!(ticks > 5, "burst should span multiple frames, got {ticks}");
    let final_text = &app
        .agent
        .as_mut()
        .unwrap()
        .transcript()
        .unwrap()
        .cards
        .front()
        .unwrap()
        .item
        .text;
    assert_eq!(final_text, &burst);
    // 文字已经全部到齐，只剩下尾巴的淡出还在走（模拟时钟下仍处于淡出窗口）。
    let chat = app.agent.as_mut().unwrap().transcript().unwrap();
    assert!(!chat.has_stream_pending());
    assert!(chat.fade_animating(now));
    assert!(
        chat.cards
            .front()
            .unwrap()
            .stream_fade_strength(now)
            .is_some_and(|strength| strength > 0.9)
    );
    assert!(
        chat.cards
            .front()
            .unwrap()
            .stream_fade_strength(now + Duration::from_millis(400))
            .is_none()
    );
}

#[test]
fn markdown_link_holds_across_deltas_and_releases_atomically_without_stalling_on_unclosed() {
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(true);
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnStarted(None, turn.clone()));

    let card_text = |app: &mut App| {
        app.agent
            .as_mut()
            .unwrap()
            .transcript()
            .unwrap()
            .cards
            .front()
            .map(|c| c.item.text.clone())
            .unwrap_or_default()
    };

    // 1. Prefix releases cleanly while incomplete link `[agent` is held.
    app.agent.as_mut().unwrap().ingest_event(
        Event::Delta(
            turn.clone(),
            "m1".into(),
            DeltaKind::Message,
            "请查看 [agent".into(),
        ),
        true,
    );
    let mut now = Instant::now();
    for _ in 0..5 {
        now += Duration::from_millis(16);
        app.advance_agent_stream(now);
    }
    assert_eq!(card_text(&mut app), "请查看 ");

    // 2. Partial link target continues holding.
    app.agent.as_mut().unwrap().ingest_event(
        Event::Delta(
            turn.clone(),
            "m1".into(),
            DeltaKind::Message,
            ".rs](file:///C:/repo/agent".into(),
        ),
        true,
    );
    now += Duration::from_millis(16);
    app.advance_agent_stream(now);
    assert_eq!(card_text(&mut app), "请查看 ");

    // 3. Closing `)` arrives: entire `[agent.rs](file:///C:/repo/agent.rs)` releases in one tick.
    app.agent.as_mut().unwrap().ingest_event(
        Event::Delta(
            turn.clone(),
            "m1".into(),
            DeltaKind::Message,
            ".rs) 的改动".into(),
        ),
        true,
    );
    let mut saw_atomic_link = false;
    while app
        .agent
        .as_mut()
        .unwrap()
        .transcript()
        .unwrap()
        .has_stream_pending()
    {
        now += Duration::from_millis(16);
        app.advance_agent_stream(now);
        let revealed = card_text(&mut app);
        if revealed.len() > "请查看 ".len() {
            assert!(
                revealed.starts_with("请查看 [agent.rs](file:///C:/repo/agent.rs)"),
                "partial link leaked to UI: {revealed:?}"
            );
            saw_atomic_link = true;
            break;
        }
    }
    assert!(saw_atomic_link);
    while app
        .agent
        .as_mut()
        .unwrap()
        .transcript()
        .unwrap()
        .has_stream_pending()
    {
        now += Duration::from_millis(16);
        app.advance_agent_stream(now);
    }
    assert_eq!(
        card_text(&mut app),
        "请查看 [agent.rs](file:///C:/repo/agent.rs) 的改动"
    );

    // 4. Unclosed `[unclosed` falls back cleanly after STREAM_HOLD_IDLE_TIMEOUT.
    app.agent.as_mut().unwrap().ingest_event(
        Event::Delta(turn, "m1".into(), DeltaKind::Message, " [unclosed".into()),
        true,
    );
    now += Duration::from_millis(16);
    app.advance_agent_stream(now);
    assert_eq!(
        card_text(&mut app),
        "请查看 [agent.rs](file:///C:/repo/agent.rs) 的改动 "
    );

    for _ in 0..40 {
        if !app
            .agent
            .as_mut()
            .unwrap()
            .transcript()
            .unwrap()
            .has_stream_pending()
        {
            break;
        }
        now += Duration::from_millis(16);
        app.advance_agent_stream(now);
    }
    assert!(
        !app.agent
            .as_mut()
            .unwrap()
            .transcript()
            .unwrap()
            .has_stream_pending()
    );
    assert_eq!(
        card_text(&mut app),
        "请查看 [agent.rs](file:///C:/repo/agent.rs) 的改动 [unclosed"
    );
}

#[test]
fn multiline_markdown_structures_hold_across_deltas_before_reflowing() {
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(true);
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnStarted(None, turn.clone()));

    let card_text = |app: &mut App| {
        app.agent
            .as_mut()
            .unwrap()
            .transcript()
            .unwrap()
            .cards
            .front()
            .map(|card| card.item.text.clone())
            .unwrap_or_default()
    };
    let table = "| Name | Value |\n| --- | --- |\n| one | 1 |\n";
    app.agent.as_mut().unwrap().ingest_event(
        Event::Delta(turn.clone(), "m1".into(), DeltaKind::Message, table.into()),
        true,
    );
    let mut now = Instant::now();
    for _ in 0..5 {
        now += Duration::from_millis(16);
        app.advance_agent_stream(now);
    }
    assert_eq!(card_text(&mut app), "");

    app.agent.as_mut().unwrap().ingest_event(
        Event::Delta(
            turn.clone(),
            "m1".into(),
            DeltaKind::Message,
            "\nDone.".into(),
        ),
        true,
    );
    let mut saw_atomic_table = false;
    while app
        .agent
        .as_mut()
        .unwrap()
        .transcript()
        .unwrap()
        .has_stream_pending()
    {
        now += Duration::from_millis(16);
        app.advance_agent_stream(now);
        let revealed = card_text(&mut app);
        if !revealed.is_empty() {
            assert!(
                revealed.starts_with(table),
                "partial table leaked to UI: {revealed:?}"
            );
            saw_atomic_table = true;
        }
    }
    assert!(saw_atomic_table);
    assert_eq!(card_text(&mut app), format!("{table}\nDone."));

    let styled = "**first line\nsecond line**";
    app.agent.as_mut().unwrap().ingest_event(
        Event::Delta(
            turn.clone(),
            "m1".into(),
            DeltaKind::Message,
            "**first line\n".into(),
        ),
        true,
    );
    now += Duration::from_millis(16);
    app.advance_agent_stream(now);
    assert!(
        !card_text(&mut app).contains("**first line"),
        "partial multiline emphasis leaked to UI"
    );
    app.agent.as_mut().unwrap().ingest_event(
        Event::Delta(
            turn,
            "m1".into(),
            DeltaKind::Message,
            "second line** done.".into(),
        ),
        true,
    );
    while app
        .agent
        .as_mut()
        .unwrap()
        .transcript()
        .unwrap()
        .has_stream_pending()
    {
        now += Duration::from_millis(16);
        app.advance_agent_stream(now);
    }
    assert!(card_text(&mut app).contains(styled));
}

#[test]
fn running_turn_eases_into_a_new_line_without_an_event_follow_request() {
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(true);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.event(Event::Delta(
        turn.clone(),
        "reply".into(),
        DeltaKind::Message,
        "Existing line  \n".repeat(40) + "Last line",
    ));
    paint(&mut app);

    let panel = app.agent.as_mut().unwrap();
    let initial = panel.transcript().unwrap().follow_pos.unwrap();
    panel.event(Event::Delta(
        turn,
        "reply".into(),
        DeltaKind::Message,
        "  \nNew line".into(),
    ));
    panel.transcript().unwrap().follow_smooth = false;
    paint(&mut app);

    let panel = app.agent.as_mut().unwrap();
    let viewport_height = panel.viewport.h;
    let chat = panel.transcript().unwrap();
    let actual = chat.follow_pos.unwrap();
    let (row, bottom_offset) = chat.bottom(viewport_height);
    assert_eq!(actual.0, initial.0);
    assert_eq!(actual.0, chat.first + row);
    assert!(actual.1 > initial.1 && actual.1 < bottom_offset);
    assert!(chat.follow_animating);
}

#[test]
fn smooth_follow_glides_toward_bottom_and_detaches_without_jump_on_scroll_up() {
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(true);
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn.clone(),
        "base".into(),
        DeltaKind::Message,
        "Seed line\n".repeat(40),
    ));
    paint(&mut app);
    let initial_pos = app
        .agent
        .as_mut()
        .unwrap()
        .transcript()
        .unwrap()
        .follow_pos
        .unwrap();

    // Append a large chunk via smooth path (e.g. a completed item) so target moves down.
    app.agent.as_mut().unwrap().ingest_event(
        Event::Item(
            turn,
            Item {
                id: "extra".into(),
                kind: ItemKind::Message,
                text: "More content line\n\n".repeat(30),
                output: String::new(),
                status: "completed".into(),
                files: Vec::new(),
                file_stats: Vec::new(),
                cwd: None,
                exit_code: None,
                duration_ms: None,
            },
            true,
        ),
        true,
    );
    paint(&mut app);
    let mid_pos = {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        assert!(chat.anchor.is_none());
        assert!(chat.follow_animating);
        chat.follow_pos.unwrap()
    };
    assert!(app.agent_animating());
    // Should have advanced smoothly past initial_pos without snapping all the way to bottom.
    assert!(mid_pos.0 > initial_pos.0 || mid_pos.1 > initial_pos.1);
    let bottom = {
        let panel = app.agent.as_mut().unwrap();
        let h = panel.viewport.h;
        let chat = panel.transcript().unwrap();
        let (row, off) = chat.bottom(h);
        (chat.first + row, off)
    };
    assert!(mid_pos.0 < bottom.0 || (mid_pos.0 == bottom.0 && mid_pos.1 < bottom.1));

    // Scrolling up mid-glide anchors relative to the visual mid_pos instead of jumping to bottom.
    let area = app.agent.as_ref().unwrap().viewport;
    assert!(app.scroll_agent(area.x + 5.0, area.y + 5.0, 0.0, -40.0));
    let chat = app.agent.as_mut().unwrap().transcript().unwrap();
    assert!(!chat.follow_animating);
    let anchor = chat.anchor.unwrap();
    assert!(anchor.0 < bottom.0 || (anchor.0 == bottom.0 && anchor.1 < bottom.1 - 40.0));
}

#[test]
fn render_caches_keep_small_overscan_and_evict_on_session_tab_and_panel_hide() {
    let (mut app, _turn) = test_panel(40);
    paint(&mut app);

    {
        let panel = app.agent.as_mut().unwrap();
        let vh = panel.viewport.h;
        let chat = panel.transcript().unwrap();
        let laid_count = chat
            .cards
            .iter()
            .filter(|card| card.layout.is_some())
            .count();
        assert!(laid_count > 0 && laid_count < 40);
        // Overscan retains layouts only within `chat.laid`.
        for (idx, card) in chat.cards.iter().enumerate() {
            let ordinal = chat.first + idx;
            if !chat.laid.contains(&ordinal) {
                assert!(card.layout.is_none());
            }
        }
        chat.scroll(-400.0, vh);
    }
    paint(&mut app);
    {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        for (idx, card) in chat.cards.iter().enumerate() {
            let ordinal = chat.first + idx;
            if !chat.laid.contains(&ordinal) {
                assert!(card.layout.is_none());
            }
        }
    }

    // Switching sessions clears cached layouts on the previous conversation.
    {
        let panel = app.agent.as_mut().unwrap();
        panel.conversations.insert(
            "other".into(),
            Conversation::new(Session {
                id: "other".into(),
                cwd: PathBuf::new(),
                title: "Other".into(),
                model: None,
                effort: None,
                updated_at: None,
            }),
        );
        panel.select("other".into());
        assert!(
            panel.conversations["sample"]
                .transcript
                .cards
                .iter()
                .all(|card| card.layout.is_none())
        );
        panel.select("sample".into());
    }
    paint(&mut app);
    assert!(
        app.agent.as_ref().unwrap().conversations["sample"]
            .transcript
            .cards
            .iter()
            .any(|card| card.layout.is_some())
    );

    // Switching away from Chat tab clears layouts and hit caches.
    app.agent.as_mut().unwrap().show_tab(Tab::History);
    {
        let panel = app.agent.as_ref().unwrap();
        assert!(panel.hits.is_empty());
        assert!(panel.text_hits.is_empty());
        assert!(
            panel.conversations["sample"]
                .transcript
                .cards
                .iter()
                .all(|card| card.layout.is_none())
        );
    }

    app.agent.as_mut().unwrap().show_tab(Tab::Chat);
    paint(&mut app);
    // Hiding the Agent sidebar clears layouts and hit caches.
    app.toggle_agent();
    let panel = app.agent.as_ref().unwrap();
    assert!(!panel.shown);
    assert!(panel.hits.is_empty());
    assert!(panel.text_hits.is_empty());
    assert!(
        panel.conversations["sample"]
            .transcript
            .cards
            .iter()
            .all(|card| card.layout.is_none())
    );
}

#[test]
fn lru_eviction_unloads_oldest_inactive_sessions_and_enforces_checkpoint_and_panel_budgets() {
    let mut panel = Panel::new();
    let make_session = |id: &str, text_bytes: usize| {
        let mut conv = Conversation::new(Session {
            id: id.into(),
            cwd: PathBuf::new(),
            title: id.into(),
            model: None,
            effort: None,
            updated_at: None,
        });
        conv.transcript.push(Card::new(
            TurnKey {
                session: id.into(),
                turn: "t1".into(),
            },
            Item {
                id: "m1".into(),
                kind: ItemKind::Message,
                text: "x".repeat(text_bytes),
                output: String::new(),
                status: String::new(),
                files: Vec::new(),
                file_stats: Vec::new(),
                cwd: None,
                exit_code: None,
                duration_ms: None,
            },
            true,
        ));
        conv
    };

    for id in ["s0", "s1", "s2", "s3", "s4", "s6", "s5"] {
        panel.conversations.insert(id.into(), make_session(id, 128));
        panel.touch_conversation(id);
    }
    panel
        .conversations
        .get_mut("s1")
        .unwrap()
        .draft
        .set_text("unsent draft");
    panel.conversations.get_mut("s2").unwrap().running = Some(TurnKey {
        session: "s2".into(),
        turn: "run".into(),
    });
    panel.select("s5".into());

    // `s0` is oldest unprotected inactive beyond MAX_INACTIVE_LOADED (3): s0 evicted; s3/s4/s6 kept.
    assert!(!panel.conversations["s0"].loaded);
    assert!(panel.conversations["s0"].transcript.cards.is_empty());
    assert!(panel.conversations["s1"].loaded);
    assert!(panel.conversations["s2"].loaded);
    assert!(panel.conversations["s3"].loaded);
    assert!(panel.conversations["s4"].loaded);
    assert!(panel.conversations["s6"].loaded);
    assert!(panel.conversations["s5"].loaded);

    // Checkpoints > PANEL_CHECKPOINT_BYTES (8 MiB) trim oldest non-selected checkpoints first.
    let make_cp = |bytes: usize| {
        let mut cp = TurnCheckpoint::default();
        cp.dirty_files
            .insert(PathBuf::from("big.txt"), Some(vec![b'a'; bytes]));
        cp
    };
    for id in ["s3", "s4", "s6", "s5"] {
        panel.conversations.get_mut(id).unwrap().store_checkpoint(
            TurnKey {
                session: id.into(),
                turn: "cp".into(),
            },
            make_cp(3 * 1024 * 1024),
        );
    }
    panel.limit_checkpoints();
    let cp_total: usize = panel
        .conversations
        .values()
        .flat_map(|s| s.turn_checkpoints.values())
        .map(TurnCheckpoint::byte_len)
        .sum();
    assert!(cp_total <= memory::PANEL_CHECKPOINT_BYTES);
    assert!(!panel.conversations["s5"].turn_checkpoints.is_empty());

    // Transcript bytes > PANEL_BYTES (16 MiB) trim panel-wide transcripts down to budget.
    for id in ["s3", "s4", "s6", "s5"] {
        let conv = panel.conversations.get_mut(id).unwrap();
        conv.transcript.clear();
        for card_idx in 0..20 {
            conv.transcript.push(Card::new(
                TurnKey {
                    session: id.into(),
                    turn: format!("t{card_idx}"),
                },
                Item {
                    id: format!("m{card_idx}"),
                    kind: ItemKind::Message,
                    text: "a".repeat(300 * 1024),
                    output: String::new(),
                    status: String::new(),
                    files: Vec::new(),
                    file_stats: Vec::new(),
                    cwd: None,
                    exit_code: None,
                    duration_ms: None,
                },
                true,
            ));
        }
    }
    panel.limit_transcripts();
    let total_bytes: usize = panel
        .conversations
        .values()
        .map(|s| s.transcript.bytes)
        .sum();
    assert!(total_bytes <= memory::PANEL_BYTES);
}

#[test]
fn batched_streaming_emits_in_micro_batches_and_maintains_incremental_line_context() {
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(true);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    let burst = "Hello batched streaming world!\n".repeat(25);
    panel.ingest_event(
        Event::Delta(turn, "m1".into(), DeltaKind::Message, burst.clone()),
        true,
    );

    let t0 = Instant::now();
    app.advance_agent_stream(t0);
    let len_after_initial = app.agent.as_ref().unwrap().conversations["sample"]
        .transcript
        .cards[0]
        .item
        .text
        .len();
    assert!(len_after_initial > 10 && len_after_initial < burst.len());
    assert!(
        app.agent.as_ref().unwrap().conversations["sample"]
            .transcript
            .stream_ctx
            .is_some()
    );

    // Intermediate 16ms frames inside the 50ms window skip re-emitting.
    for ms in [16, 32, 48] {
        let changed = app
            .agent
            .as_mut()
            .unwrap()
            .current_mut()
            .unwrap()
            .advance_stream(t0 + Duration::from_millis(ms));
        assert!(!changed);
        assert_eq!(
            app.agent.as_ref().unwrap().conversations["sample"]
                .transcript
                .cards[0]
                .item
                .text
                .len(),
            len_after_initial
        );
    }

    // Crossing the 50ms cadence emits the next batch cleanly.
    let emitted = app
        .agent
        .as_mut()
        .unwrap()
        .current_mut()
        .unwrap()
        .advance_stream(t0 + Duration::from_millis(64));
    assert!(emitted);
    let len_after_second = app.agent.as_ref().unwrap().conversations["sample"]
        .transcript
        .cards[0]
        .item
        .text
        .len();
    assert!(len_after_second > len_after_initial);
}

#[test]
fn history_trimmed_event_surfaces_subtle_top_notice_without_older_button() {
    let (mut app, turn) = test_panel(2);
    app.agent.as_mut().unwrap().ingest_event(
        Event::SessionHistoryTrimmed {
            session: turn.session,
            kept_turns: 24,
            trimmed_turns: 11,
        },
        false,
    );
    let panel = app.agent.as_ref().unwrap();
    assert_eq!(panel.history_trimmed(), Some((24, 11)));
    assert!(panel.older().is_none());

    paint(&mut app);
    assert!(
        !app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::Older))
    );
}

#[test]
fn plan_card_renders_structured_checklist_without_two_line_truncation() {
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.event(Event::Item(
        turn.clone(),
        Item {
            id: "plan".into(),
            kind: ItemKind::Plan,
            text: "\
- completed: Step 1
- in_progress: Step 2
- pending: Step 3
- pending: Step 4
- pending: Step 5
"
            .into(),
            output: String::new(),
            status: String::new(),
            files: Vec::new(),
            file_stats: Vec::new(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
        },
        false,
    ));
    paint(&mut app);

    {
        let panel = app.agent.as_mut().unwrap();
        assert!(
            !panel
                .hits
                .iter()
                .any(|(_, hit)| matches!(hit, Hit::Expand(_)))
        );
        let card = &panel.conversations[&turn.session].transcript.cards[0];
        assert!(!card.expanded);
        let selected = card.layout.as_ref().unwrap().selected_text(TextSelection {
            card: 0,
            anchor: TextPoint {
                section: 0,
                offset: 0,
            },
            head: TextPoint {
                section: 4,
                offset: usize::MAX,
            },
        });
        assert_eq!(selected, "Step 1\nStep 2\nStep 3\nStep 4\nStep 5");
    }

    // Long plans (>10 tasks) window around active step and become expandable.
    let mut long_plan = String::new();
    for i in 1..=14 {
        let status = if i < 12 {
            "completed"
        } else if i == 12 {
            "in_progress"
        } else {
            "pending"
        };
        long_plan.push_str(&format!("- {status}: Task {i}\n"));
    }
    app.agent.as_mut().unwrap().event(Event::Item(
        turn.clone(),
        Item {
            id: "plan".into(),
            kind: ItemKind::Plan,
            text: long_plan,
            output: String::new(),
            status: String::new(),
            files: Vec::new(),
            file_stats: Vec::new(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
        },
        false,
    ));
    paint(&mut app);

    let collapsed_height = {
        let panel = app.agent.as_mut().unwrap();
        let expand_ordinal = panel.hits.iter().find_map(|(_, hit)| match hit {
            Hit::Expand(ordinal) => Some(*ordinal),
            _ => None,
        });
        assert!(expand_ordinal.is_some());
        let card = &panel.conversations[&turn.session].transcript.cards[0];
        let text = card.layout.as_ref().unwrap().selected_text(TextSelection {
            card: 0,
            anchor: TextPoint {
                section: 0,
                offset: 0,
            },
            head: TextPoint {
                section: 10,
                offset: usize::MAX,
            },
        });
        assert!(text.contains("Task 12"));
        assert!(!text.contains("Task 1\n"));
        card.height
    };

    {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        chat.cards[0].expanded = true;
    }
    paint(&mut app);

    let card = &app.agent.as_ref().unwrap().conversations[&turn.session]
        .transcript
        .cards[0];
    assert!(card.height > collapsed_height);
    let expanded_text = card.layout.as_ref().unwrap().selected_text(TextSelection {
        card: 0,
        anchor: TextPoint {
            section: 0,
            offset: 0,
        },
        head: TextPoint {
            section: 13,
            offset: usize::MAX,
        },
    });
    assert!(expanded_text.contains("Task 1\n"));
    assert!(expanded_text.contains("Task 14"));
}

/// 消息还在流式输出时不提前露出时间和复制按钮，避免按钮随文字逐行下移造成抖动。
#[test]
fn message_footer_appears_only_after_the_stream_finishes() {
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(true);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    let burst = "流式输出中的消息，还在继续增长。\n".repeat(20);
    panel.ingest_event(
        Event::Delta(turn.clone(), "m1".into(), DeltaKind::Message, burst),
        true,
    );

    let copy_hits = |app: &mut App| {
        app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .filter(|(_, hit)| matches!(hit, Hit::CopyMessage(_)))
            .count()
    };

    let mut now = Instant::now();
    app.advance_agent_stream(now);
    paint(&mut app);
    assert!(
        app.agent
            .as_mut()
            .unwrap()
            .transcript()
            .unwrap()
            .card_streaming(0),
        "the card should still be revealing buffered text"
    );
    assert_eq!(
        copy_hits(&mut app),
        0,
        "footer stays hidden while the message streams"
    );
    assert!(
        !app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::Expand(_) | Hit::ToggleProcess(_))),
        "a streaming reply has neither a tool heading nor a process summary"
    );

    app.agent
        .as_mut()
        .unwrap()
        .ingest_event(Event::TurnEnded(turn, TurnStatus::Completed), true);
    let mut ticks = 0;
    while app
        .agent
        .as_mut()
        .unwrap()
        .transcript()
        .unwrap()
        .has_stream_pending()
    {
        now += Duration::from_millis(16);
        app.advance_agent_stream(now);
        ticks += 1;
        assert!(ticks < 1200, "stream buffer should finish in bounded time");
    }
    paint(&mut app);
    assert_eq!(
        copy_hits(&mut app),
        1,
        "footer appears once the message is fully revealed"
    );
}

/// 流式尾巴的渐变在停笔后淡出，最终完全展开，不能一直压暗最后一段文字。
#[test]
fn stream_fade_settles_after_the_message_stops_growing() {
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(true);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.ingest_event(
        Event::Delta(turn, "m1".into(), DeltaKind::Message, "hello world".into()),
        true,
    );

    let t0 = Instant::now();
    app.advance_agent_stream(t0);
    let later = t0 + Duration::from_millis(400);
    let (fading, strength, settled_strength, settled_fading) = {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        let card = &chat.cards[0];
        (
            chat.fade_animating(t0),
            card.stream_fade_strength(t0),
            card.stream_fade_strength(later),
            chat.fade_animating(later),
        )
    };
    assert!(fading, "fade should still be animating while fresh");
    assert!(
        strength.is_some_and(|s| s > 0.9),
        "fresh text should start at full fade strength"
    );
    // 停笔期间仍然安排动画帧，让尾巴继续淡出。
    assert!(app.agent_animating());
    assert_eq!(settled_strength, None, "fade must settle to fully revealed");
    assert!(!settled_fading, "fade animation must stop once settled");
}

/// 复制按钮点完后短暂显示 ✓：消息、代码块、审批三处都进入这个状态，过期后恢复。
#[test]
fn copy_buttons_show_a_check_mark_after_copying() {
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.event(Event::Delta(
        turn.clone(),
        "m1".into(),
        DeltaKind::Message,
        "例子：\n\n```rust\nfn main() {}\n```".into(),
    ));
    paint(&mut app);

    click_hit(&mut app, |hit| matches!(hit, Hit::CopyMessage(_)));
    assert!(matches!(
        app.agent.as_ref().unwrap().copied_target(Instant::now()),
        Some(CopiedTarget::Message(_))
    ));
    assert!(
        app.agent_animating(),
        "the check mark needs frames to expire"
    );
    assert!(
        app.clipboard
            .copied
            .as_deref()
            .is_some_and(|text| text.contains("fn main() {}")),
        "the whole message should be on the clipboard"
    );

    paint(&mut app);
    click_hit(&mut app, |hit| matches!(hit, Hit::CopyCode(_)));
    assert!(matches!(
        app.agent.as_ref().unwrap().copied_target(Instant::now()),
        Some(CopiedTarget::Code(_))
    ));
    assert!(
        app.clipboard
            .copied
            .as_deref()
            .is_some_and(|text| text.contains("fn main() {}")),
        "the code block should be on the clipboard"
    );

    // 审批卡片上的复制按钮同样换成 ✓。
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::Approval(Approval {
        id: 7,
        turn,
        item: "command".into(),
        kind: winc_agent::ApprovalKind::Command,
        details: "echo hi".into(),
        command: None,
        reviewable: true,
        decisions: vec![ApprovalDecision::Accept, ApprovalDecision::Decline],
    }));
    paint(&mut app);
    click_hit(&mut app, |hit| matches!(hit, Hit::CopyApproval));
    assert!(matches!(
        app.agent.as_ref().unwrap().copied_target(Instant::now()),
        Some(CopiedTarget::Approval)
    ));

    // 1.5 秒后恢复原样，也不再因为这条反馈出帧。
    let now = Instant::now();
    let panel = app.agent.as_ref().unwrap();
    assert!(panel.copied_target(now + Duration::from_secs(2)).is_none());

    // 剪贴板不可用时不要显示 ✓。
    let panel = app.agent.as_mut().unwrap();
    panel.copied = None;
    app.clipboard.unavailable = true;
    paint(&mut app);
    click_hit(&mut app, |hit| matches!(hit, Hit::CopyApproval));
    assert!(
        app.agent
            .as_ref()
            .unwrap()
            .copied_target(Instant::now())
            .is_none()
    );
}

#[test]
fn opencode_usage_is_remembered_and_restored_when_the_session_is_reopened() {
    let (mut app, turn) = test_panel(0);
    let (provider, _commands, events) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.backend = Backend::OpenCode;
    panel.provider = Some(Box::new(provider));
    events.borrow_mut().extend([
        Event::Tokens(turn.clone(), 311_887, 82_938, Some(475_000)),
        Event::SessionCost(turn.session.clone(), 0.42, "USD".into()),
        Event::TurnEnded(turn.clone(), TurnStatus::Completed),
    ]);
    app.poll_agent();

    let usage = app
        .state
        .agent_usage
        .get("opencode:sample")
        .expect("usage should be remembered at the end of the turn");
    assert_eq!(usage.total, 311_887);
    assert_eq!(usage.last, 82_938);
    assert_eq!(usage.window, Some(475_000));
    assert_eq!(usage.cost, Some((0.42, "USD".into())));

    // 模拟重新打开历史会话：内存里没有用量，由 state 恢复。
    {
        let panel = app.agent.as_mut().unwrap();
        let conversation = panel.conversations.get_mut("sample").unwrap();
        conversation.tokens = (0, 0, None);
        conversation.cost = None;
    }
    app.poll_agent();
    let panel = app.agent.as_ref().unwrap();
    let conversation = panel.conversations.get("sample").unwrap();
    assert_eq!(conversation.tokens, (311_887, 82_938, Some(475_000)));
    assert_eq!(conversation.cost, Some((0.42, "USD".into())));
    let (_, fraction) = panel.token_summary().unwrap();
    assert_eq!(fraction, Some(82_938.0 / 475_000.0));
}

#[test]
fn background_agent_completion_marks_its_project_until_the_window_is_focused() {
    use crate::winc::Winc;

    let root = test_temp_dir("agent-background-completion");
    let foreground = root.join("foreground");
    let background = root.join("background");
    std::fs::create_dir_all(&foreground).unwrap();
    std::fs::create_dir_all(&background).unwrap();

    let (mut app, turn) = test_panel(0);
    app.editor.open_folder(&background).unwrap();
    app.focus_changed(false);
    let (provider, _, events) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.root = Some(background);
    panel.provider = Some(Box::new(provider));

    let mut winc = Winc::new(None, None);
    let foreground_key = winc.add_detached(app_in_dir(&foreground));
    let background_key = winc.add_detached(app);
    let marked = |winc: &mut Winc| {
        winc.app(foreground_key)
            .link
            .shared
            .projects
            .borrow()
            .iter()
            .filter(|project| project.unread_agent_completion)
            .map(|project| project.key)
            .collect::<Vec<_>>()
    };
    assert!(marked(&mut winc).is_empty());

    events.borrow_mut().extend([
        Event::TurnStarted(None, turn.clone()),
        Event::TurnEnded(turn, TurnStatus::Completed),
    ]);
    winc.app(background_key).poll_agent();
    winc.settle_for_test();
    assert_eq!(marked(&mut winc), vec![background_key]);

    winc.app(background_key).focus_changed(true);
    winc.settle_for_test();
    assert!(marked(&mut winc).is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn command_card_stays_collapsed_until_clicked_and_supports_copy_scroll_and_open_tab() {
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(false);
    app.config.terminal_enabled = Some(true);
    let panel = app.agent.as_mut().unwrap();
    panel.root = Some(PathBuf::from("/workspace"));
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.event(Event::Item(
        turn.clone(),
        Item {
            id: "cmd-fail".into(),
            kind: ItemKind::Command,
            text: "cargo check --all".into(),
            output: String::new(),
            status: "inProgress".into(),
            files: Vec::new(),
            file_stats: Vec::new(),
            cwd: Some(PathBuf::from("/workspace/sub")),
            exit_code: None,
            duration_ms: None,
        },
        false,
    ));
    // Streaming ANSI + carriage return updates keep the running card compact until clicked.
    let mut long_output = String::from("\x1b[32mCompiling\x1b[0m pkg\n\rDownloading 100%\n");
    for i in 1..=25 {
        long_output.push_str(&format!("line {i} at src/lib.rs:{i}\n"));
    }
    long_output.push_str("\x1b[31merror[E0001]\x1b[0m: build failed\n");
    panel.event(Event::Delta(
        turn.clone(),
        "cmd-fail".into(),
        DeltaKind::Output,
        long_output.clone(),
    ));
    paint(&mut app);
    let ordinal = {
        let panel = app.agent.as_ref().unwrap();
        let chat = &panel.conversations[&turn.session].transcript;
        let ordinal = chat.first;
        let card = &chat.cards[0];
        assert!(!card.expanded);
        assert!(card.height <= 36.0);
        assert!(panel.text_hits.iter().all(|hit| hit.card != ordinal));
        assert!(panel.command_scroll_hits.is_empty());
        assert!(!panel.hits.iter().any(|(_, hit)| matches!(
            hit,
            Hit::CopyCommandOutput(i)
                | Hit::OpenCommandOutput(i)
                | Hit::ToggleCommandFull(i) if *i == ordinal
        )));
        ordinal
    };

    // Completing with non-zero exit code still keeps the card collapsed until clicked.
    app.agent.as_mut().unwrap().event(Event::Item(
        turn.clone(),
        Item {
            id: "cmd-fail".into(),
            kind: ItemKind::Command,
            text: "cargo check --all".into(),
            output: long_output,
            status: "failed".into(),
            files: Vec::new(),
            file_stats: Vec::new(),
            cwd: Some(PathBuf::from("/workspace/sub")),
            exit_code: Some(1),
            duration_ms: Some(1400),
        },
        true,
    ));
    paint(&mut app);
    {
        let panel = app.agent.as_ref().unwrap();
        let chat = &panel.conversations[&turn.session].transcript;
        let card = &chat.cards[0];
        assert!(card.command_failed());
        assert!(!card.expanded);
        assert!(card.height <= 36.0);
        assert!(panel.text_hits.iter().all(|hit| hit.card != ordinal));
        assert!(panel.command_scroll_hits.is_empty());
        assert!(!panel.hits.iter().any(|(_, hit)| matches!(
            hit,
            Hit::CopyCommandOutput(i)
                | Hit::OpenCommandOutput(i)
                | Hit::ToggleCommandFull(i) if *i == ordinal
        )));
    }

    // Clicking the header expands the command card and reveals details and controls.
    click_hit(
        &mut app,
        |hit| matches!(hit, Hit::Expand(i) if *i == ordinal),
    );
    paint(&mut app);
    let max_scroll = {
        let panel = app.agent.as_ref().unwrap();
        let chat = &panel.conversations[&turn.session].transcript;
        let card = &chat.cards[0];
        assert!(card.expanded);
        assert!(card.height > 80.0);
        assert!(card.command_failed());
        let max = card.layout.as_ref().unwrap().command_max_scroll();
        assert!(max > 0.0);
        assert!(
            panel
                .hits
                .iter()
                .any(|(_, hit)| matches!(hit, Hit::CopyCommand(i) if *i == ordinal))
        );
        assert!(
            panel
                .hits
                .iter()
                .any(|(_, hit)| matches!(hit, Hit::CopyCommandOutput(i) if *i == ordinal))
        );
        assert!(
            panel
                .hits
                .iter()
                .any(|(_, hit)| matches!(hit, Hit::OpenCommandOutput(i) if *i == ordinal))
        );
        assert!(
            panel
                .hits
                .iter()
                .any(|(_, hit)| matches!(hit, Hit::Open(_, false)))
        );
        max
    };

    // Wheel scrolling inside the output viewport adjusts inner scroll without moving outer scroll.
    let scroll_rect = app.agent.as_ref().unwrap().command_scroll_hits[0].0;
    assert!(app.scroll_agent(scroll_rect.x + 10.0, scroll_rect.y + 10.0, 0.0, -40.0));
    {
        let panel = app.agent.as_ref().unwrap();
        let card = &panel.conversations[&turn.session].transcript.cards[0];
        assert!(card.output_scroll < max_scroll);
        assert!(!card.output_follow);
    }

    // Expanding the command card grows the tool box so the footer button is immediately visible.
    paint(&mut app);
    assert!(
        app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::ToggleCommandFull(i) if *i == ordinal))
    );

    // Copying command and ANSI-stripped output updates clipboard and feedback target.
    click_hit(
        &mut app,
        |hit| matches!(hit, Hit::CopyCommand(i) if *i == ordinal),
    );
    assert_eq!(app.clipboard.copied.as_deref(), Some("cargo check --all"));
    assert!(matches!(
        app.agent.as_ref().unwrap().copied_target(Instant::now()),
        Some(CopiedTarget::Command(i)) if *i == ordinal
    ));

    paint(&mut app);
    click_hit(
        &mut app,
        |hit| matches!(hit, Hit::CopyCommandOutput(i) if *i == ordinal),
    );
    let copied = app.clipboard.copied.as_deref().unwrap();
    assert!(!copied.contains("\x1b["));
    assert!(copied.contains("Downloading 100%"));
    assert!(copied.contains("error[E0001]: build failed"));
    assert!(matches!(
        app.agent.as_ref().unwrap().copied_target(Instant::now()),
        Some(CopiedTarget::CommandOutput(i)) if *i == ordinal
    ));

    // Opening in an editor tab creates a readonly output document and switches focus.
    paint(&mut app);
    click_hit(
        &mut app,
        |hit| matches!(hit, Hit::OpenCommandOutput(i) if *i == ordinal),
    );
    assert_eq!(app.focus, Focus::Editor);
    let doc = app.editor.active().unwrap();
    assert!(doc.readonly);
    let content = doc.text().rope().unwrap().to_string();
    assert!(content.contains("$ cargo check --all"));
    assert!(content.contains("exit: 1"));

    // Expanding full output removes inner scroll clamping.
    paint(&mut app);
    click_hit(
        &mut app,
        |hit| matches!(hit, Hit::ToggleCommandFull(i) if *i == ordinal),
    );
    paint(&mut app);
    assert_eq!(
        app.agent.as_ref().unwrap().conversations[&turn.session]
            .transcript
            .cards[0]
            .layout
            .as_ref()
            .unwrap()
            .command_max_scroll(),
        0.0
    );

    // Collapsing full output and clicking the card header returns it to compact single-line state.
    if let Some((tool_box_rect, _)) = app
        .agent
        .as_ref()
        .unwrap()
        .tool_scroll_hits
        .first()
        .cloned()
    {
        assert!(app.scroll_agent(tool_box_rect.x + 4.0, tool_box_rect.y + 4.0, 0.0, 2000.0));
        paint(&mut app);
    }
    click_hit(
        &mut app,
        |hit| matches!(hit, Hit::ToggleCommandFull(i) if *i == ordinal),
    );
    paint(&mut app);
    if let Some((tool_box_rect, _)) = app
        .agent
        .as_ref()
        .unwrap()
        .tool_scroll_hits
        .first()
        .cloned()
    {
        let _ = app.scroll_agent(tool_box_rect.x + 4.0, tool_box_rect.y + 4.0, 0.0, -2000.0);
        paint(&mut app);
    }
    click_hit(
        &mut app,
        |hit| matches!(hit, Hit::Expand(i) if *i == ordinal),
    );
    paint(&mut app);
    {
        let panel = app.agent.as_ref().unwrap();
        let card = &panel.conversations[&turn.session].transcript.cards[0];
        assert!(!card.expanded);
        assert!(card.height <= 36.0);
        assert!(panel.text_hits.iter().all(|hit| hit.card != ordinal));
    }

    // A succeeding command stays collapsed on completion and expands only on user click.
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::Item(
        turn.clone(),
        Item {
            id: "cmd-ok".into(),
            kind: ItemKind::Command,
            text: "echo ok".into(),
            output: "ok".into(),
            status: "completed".into(),
            files: Vec::new(),
            file_stats: Vec::new(),
            cwd: None,
            exit_code: Some(0),
            duration_ms: Some(25),
        },
        true,
    ));
    paint(&mut app);
    assert!(
        !app.agent.as_ref().unwrap().conversations[&turn.session]
            .transcript
            .cards[1]
            .expanded
    );

    let ok_ordinal = ordinal + 1;
    click_hit(
        &mut app,
        |hit| matches!(hit, Hit::Expand(i) if *i == ok_ordinal),
    );
    paint(&mut app);
    assert!(
        app.agent.as_ref().unwrap().conversations[&turn.session]
            .transcript
            .cards[1]
            .expanded
    );

    app.agent.as_mut().unwrap().event(Event::Item(
        turn.clone(),
        Item {
            id: "cmd-ok".into(),
            kind: ItemKind::Command,
            text: "echo ok".into(),
            output: "ok".into(),
            status: "completed".into(),
            files: Vec::new(),
            file_stats: Vec::new(),
            cwd: None,
            exit_code: Some(0),
            duration_ms: Some(30),
        },
        true,
    ));
    paint(&mut app);
    assert!(
        app.agent.as_ref().unwrap().conversations[&turn.session]
            .transcript
            .cards[1]
            .expanded
    );
}

#[test]
fn structured_command_approval_renders_fields_and_keeps_raw_copy() {
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::Approval(Approval {
        id: 11,
        turn,
        item: "cmd".into(),
        kind: winc_agent::ApprovalKind::Command,
        details: "{\"command\":\"git status\"}".into(),
        command: Some(winc_agent::CommandApproval {
            command: Some("git status".into()),
            kind: Some("shell".into()),
            cwd: Some("/workspace".into()),
            reason: Some("Inspect working tree".into()),
            network: None,
            permissions: None,
        }),
        reviewable: true,
        decisions: vec![ApprovalDecision::Accept, ApprovalDecision::Decline],
    }));
    paint(&mut app);
    let panel = app.agent.as_ref().unwrap();
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::Decide(11, ApprovalDecision::Accept)))
    );
    click_hit(&mut app, |hit| matches!(hit, Hit::CopyApproval));
    assert_eq!(
        app.clipboard.copied.as_deref(),
        Some("{\"command\":\"git status\"}")
    );
}

#[test]
fn agent_markdown_blockquote_exposes_copy_button_without_quote_markers() {
    let (mut app, turn) = test_panel(0);
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn,
        "quote-msg".into(),
        DeltaKind::Message,
        "说明：\n\n> 第一行引用  \n> 第二行引用\n".into(),
    ));
    paint(&mut app);
    assert!(
        app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::CopyQuote(_)))
    );
    click_hit(&mut app, |hit| matches!(hit, Hit::CopyQuote(_)));
    assert_eq!(
        app.clipboard.copied.as_deref(),
        Some("第一行引用\n第二行引用")
    );
    assert!(matches!(
        app.agent.as_ref().unwrap().copied_target(Instant::now()),
        Some(CopiedTarget::Quote(_))
    ));
}

#[test]
fn agent_markdown_code_block_does_not_emit_implicit_file_link_hits() {
    let (mut app, turn) = test_panel(0);
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn,
        "code-no-link".into(),
        DeltaKind::Message,
        "```rust\nlet x = a/b;\nlet path = foo/bar.rs;\n```\n".into(),
    ));
    paint(&mut app);
    assert!(
        !app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::Open(..))),
        "code blocks must not turn slash expressions into implicit file links"
    );
}

#[test]
fn agent_markdown_tall_mermaid_expand_button_toggles_instead_of_opening_file() {
    let (mut app, turn) = test_panel(0);
    let mut diagram = String::from("```mermaid\nflowchart TD\n");
    for i in 0..16 {
        diagram.push_str(&format!("  N{i}[Step {i}] --> N{}\n", i + 1));
    }
    diagram.push_str("```\n");
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn.clone(),
        "tall-mermaid".into(),
        DeltaKind::Message,
        diagram,
    ));
    paint(&mut app);
    let panel = app.agent.as_ref().unwrap();
    assert!(
        !panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::Open(..))),
        "mermaid expand pill must not be parsed as a file link"
    );
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::ToggleMarkdownDetails(..))),
        "tall mermaid diagram should expose ToggleMarkdownDetails hit"
    );
    let collapsed_height = panel.conversations[&turn.session]
        .transcript
        .cards
        .back()
        .unwrap()
        .height;
    click_hit(&mut app, |hit| {
        matches!(hit, Hit::ToggleMarkdownDetails(..))
    });
    paint(&mut app);
    let expanded_height = app.agent.as_ref().unwrap().conversations[&turn.session]
        .transcript
        .cards
        .back()
        .unwrap()
        .height;
    assert!(
        expanded_height > collapsed_height,
        "expanding a tall mermaid diagram should increase card height ({expanded_height} <= {collapsed_height})"
    );
}

#[test]
fn agent_markdown_soft_breaks_join_lines_inside_paragraph() {
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::Delta(
        turn.clone(),
        "soft-a".into(),
        DeltaKind::Message,
        "alpha\nbeta\n".into(),
    ));
    panel.event(Event::Delta(
        turn.clone(),
        "soft-b".into(),
        DeltaKind::Message,
        "alpha beta\n".into(),
    ));
    paint(&mut app);
    let cards = &app.agent.as_ref().unwrap().conversations[&turn.session]
        .transcript
        .cards;
    let joined_a = cards
        .iter()
        .find(|c| c.item.id == "soft-a")
        .unwrap()
        .height;
    let joined_b = cards
        .iter()
        .find(|c| c.item.id == "soft-b")
        .unwrap()
        .height;
    assert_eq!(
        joined_a, joined_b,
        "single soft line break should join just like a space"
    );
}

#[test]
fn agent_markdown_details_and_anchor_jump_work() {
    let (mut app, turn) = test_panel(0);
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn.clone(),
        "details-fn".into(),
        DeltaKind::Message,
        "# Top\n\nText with note[^1].\n\n<details>\n<summary>More details</summary>\n\nHidden body line.\n\n</details>\n\n[^1]: Footnote body.\n".into(),
    ));
    paint(&mut app);
    let collapsed_h = app.agent.as_ref().unwrap().conversations[&turn.session]
        .transcript
        .cards
        .back()
        .unwrap()
        .height;
    assert!(
        app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::ToggleMarkdownDetails(..))),
        "details summary should expose a ToggleMarkdownDetails hit"
    );
    click_hit(&mut app, |hit| {
        matches!(hit, Hit::ToggleMarkdownDetails(..))
    });
    paint(&mut app);
    let expanded_h = app.agent.as_ref().unwrap().conversations[&turn.session]
        .transcript
        .cards
        .back()
        .unwrap()
        .height;
    assert!(
        expanded_h > collapsed_h,
        "opening <details> should increase card height ({expanded_h} <= {collapsed_h})"
    );
    assert!(
        app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::JumpMarkdownAnchor(_, anchor) if anchor == "#fn-1")),
        "footnote reference should emit JumpMarkdownAnchor(\"#fn-1\")"
    );
    click_hit(&mut app, |hit| {
        matches!(hit, Hit::JumpMarkdownAnchor(_, anchor) if anchor == "#fn-1")
    });
    assert!(
        app.agent.as_ref().unwrap().conversations[&turn.session]
            .transcript
            .cards
            .back()
            .unwrap()
            .anchor_flash
            .is_some(),
        "jumping to a footnote anchor should trigger anchor_flash"
    );
}

#[test]
fn agent_markdown_long_code_block_collapses_and_expands() {
    let (mut app, turn) = test_panel(0);
    let mut code = String::from("```rust\n");
    for i in 0..32 {
        code.push_str(&format!("let line_{i} = {i};\n"));
    }
    code.push_str("```\n");
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn.clone(),
        "long-code".into(),
        DeltaKind::Message,
        code,
    ));
    paint(&mut app);
    let collapsed_h = app.agent.as_ref().unwrap().conversations[&turn.session]
        .transcript
        .cards
        .back()
        .unwrap()
        .height;
    assert!(
        app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::ToggleMarkdownDetails(..))),
        "long code block should expose expand toggle"
    );
    click_hit(&mut app, |hit| {
        matches!(hit, Hit::ToggleMarkdownDetails(..))
    });
    paint(&mut app);
    let expanded_h = app.agent.as_ref().unwrap().conversations[&turn.session]
        .transcript
        .cards
        .back()
        .unwrap()
        .height;
    assert!(
        expanded_h > collapsed_h,
        "expanding long code block should increase card height ({expanded_h} <= {collapsed_h})"
    );
}

#[test]
fn agent_markdown_table_and_block_math_expose_copy_chips() {
    let (mut app, turn) = test_panel(0);
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn,
        "table-math".into(),
        DeltaKind::Message,
        "| K | V |\n| --- | --- |\n| a | 1 |\n\n$$\nx^2 + 1\n$$\n".into(),
    ));
    paint(&mut app);
    let panel = app.agent.as_ref().unwrap();
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::CopyLabeled("MD", _))),
        "table should expose MD copy chip"
    );
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::CopyLabeled("CSV", _))),
        "table should expose CSV copy chip"
    );
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::CopyLabeled("LaTeX", _))),
        "block math should expose LaTeX copy chip"
    );
    click_hit(&mut app, |hit| matches!(hit, Hit::CopyLabeled("CSV", _)));
    assert_eq!(app.clipboard.copied.as_deref(), Some("K,V\na,1"));
}

#[test]
fn agent_markdown_inline_math_keeps_body_style_and_runs_shell_button() {
    let (mut app, turn) = test_panel(0);
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn,
        "inline-math-shell".into(),
        DeltaKind::Message,
        "Formula $x^2 + 1$ inline.\n\n```sh\necho hi\n```\n".into(),
    ));
    paint(&mut app);
    let panel = app.agent.as_ref().unwrap();
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::ToggleAgentCodeWrap)),
        "code block should expose wrap toggle button"
    );
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::RunAgentCode(cmd) if cmd.trim() == "echo hi")),
        "shell code block should expose run-in-terminal button"
    );
}

#[test]
fn agent_markdown_mini_toc_renders_for_long_multi_heading_reply() {
    let (mut app, turn) = test_panel(0);
    let body = format!(
        "# Section One\n\n{}\n\n## Section Two\n\n{}\n\n### Section Three\n\n{}\n",
        "Detailed explanation text. ".repeat(6),
        "More explanation text. ".repeat(6),
        "Final details text. ".repeat(6),
    );
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn.clone(),
        "mini-toc".into(),
        DeltaKind::Message,
        body,
    ));
    paint(&mut app);
    let collapsed_h = app.agent.as_ref().unwrap().conversations[&turn.session]
        .transcript
        .cards
        .back()
        .unwrap()
        .height;
    assert!(
        app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::ToggleMarkdownDetails(..))),
        "long multi-heading reply should render collapsible mini TOC"
    );
    click_hit(&mut app, |hit| {
        matches!(hit, Hit::ToggleMarkdownDetails(..))
    });
    paint(&mut app);
    let expanded_h = app.agent.as_ref().unwrap().conversations[&turn.session]
        .transcript
        .cards
        .back()
        .unwrap()
        .height;
    assert!(
        expanded_h > collapsed_h,
        "expanding mini TOC should increase card height ({expanded_h} <= {collapsed_h})"
    );
    assert!(
        app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::JumpMarkdownAnchor(_, a) if a == "#section-two")),
        "expanded mini TOC should link to heading anchors"
    );
}

#[test]
fn agent_find_bar_matches_and_steps_between_cards() {
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::Delta(
        turn.clone(),
        "m1".into(),
        DeltaKind::Message,
        "first alpha needle\n".into(),
    ));
    panel.event(Event::Delta(
        turn.clone(),
        "m2".into(),
        DeltaKind::Message,
        "unrelated text\n".into(),
    ));
    panel.event(Event::Delta(
        turn,
        "m3".into(),
        DeltaKind::Message,
        "second ALPHA needle\n".into(),
    ));
    panel.find_open = true;
    panel.find_focused = true;
    panel.find_field.set_text("alpha");
    paint(&mut app);
    let matches = app.agent.as_ref().unwrap().find_matches();
    assert_eq!(matches.len(), 2);
    click_hit(&mut app, |hit| matches!(hit, Hit::AgentFindNext));
    assert_eq!(app.agent.as_ref().unwrap().find_current, 1);
    click_hit(&mut app, |hit| matches!(hit, Hit::AgentFindPrev));
    assert_eq!(app.agent.as_ref().unwrap().find_current, 0);
    click_hit(&mut app, |hit| matches!(hit, Hit::AgentFindClose));
    assert!(!app.agent.as_ref().unwrap().find_open);
    assert!(app.agent.as_ref().unwrap().find_query.is_empty());
}

#[test]
fn tool_cards_stay_collapsed_while_running_succeeded_and_failed_until_clicked() {
    let kinds = [
        ItemKind::Command,
        ItemKind::Test,
        ItemKind::Read,
        ItemKind::Search,
        ItemKind::Subagent,
        ItemKind::FileChange,
        ItemKind::Tool,
    ];
    for kind in kinds {
        for terminal_status in ["completed", "failed"] {
            let (mut app, turn) = test_panel(0);
            app.config.ui_animations = Some(false);
            let files = if kind == ItemKind::FileChange {
                vec![PathBuf::from("src/lib.rs")]
            } else {
                Vec::new()
            };
            {
                let panel = app.agent.as_mut().unwrap();
                panel.event(Event::TurnStarted(None, turn.clone()));
                panel.event(Event::Item(
                    turn.clone(),
                    Item {
                        id: "tool-1".into(),
                        kind,
                        text: "run tool action".into(),
                        output: String::new(),
                        status: "inProgress".into(),
                        files: files.clone(),
                        file_stats: Vec::new(),
                        cwd: None,
                        exit_code: None,
                        duration_ms: None,
                    },
                    false,
                ));
                panel.event(Event::Delta(
                    turn.clone(),
                    "tool-1".into(),
                    DeltaKind::Output,
                    "tool output line 1\ntool output line 2\n".into(),
                ));
            }
            paint(&mut app);
            let ordinal = {
                let panel = app.agent.as_ref().unwrap();
                let chat = &panel.conversations[&turn.session].transcript;
                let ordinal = chat.first;
                let card = &chat.cards[0];
                assert!(
                    !card.expanded,
                    "{kind:?} should stay collapsed while running"
                );
                assert!(
                    card.height <= 36.0,
                    "{kind:?} running height should be compact, got {}",
                    card.height
                );
                assert!(
                    panel.text_hits.iter().all(|hit| hit.card != ordinal),
                    "{kind:?} running card should not lay out body text"
                );
                ordinal
            };

            app.agent.as_mut().unwrap().event(Event::Item(
                turn.clone(),
                Item {
                    id: "tool-1".into(),
                    kind,
                    text: "run tool action".into(),
                    output: "tool output line 1\ntool output line 2\n".into(),
                    status: terminal_status.into(),
                    files,
                    file_stats: Vec::new(),
                    cwd: None,
                    exit_code: (terminal_status == "failed"
                        && matches!(kind, ItemKind::Command | ItemKind::Test))
                    .then_some(1),
                    duration_ms: Some(42),
                },
                true,
            ));
            paint(&mut app);
            {
                let panel = app.agent.as_ref().unwrap();
                let card = &panel.conversations[&turn.session].transcript.cards[0];
                assert!(
                    !card.expanded,
                    "{kind:?} ({terminal_status}) should stay collapsed after completion"
                );
                assert!(
                    card.height <= 36.0,
                    "{kind:?} ({terminal_status}) height should stay compact, got {}",
                    card.height
                );
                assert!(
                    panel.text_hits.iter().all(|hit| hit.card != ordinal),
                    "{kind:?} ({terminal_status}) should not lay out body text before click"
                );
            }

            click_hit(
                &mut app,
                |hit| matches!(hit, Hit::Expand(i) if *i == ordinal),
            );
            paint(&mut app);
            {
                let panel = app.agent.as_ref().unwrap();
                let card = &panel.conversations[&turn.session].transcript.cards[0];
                assert!(card.expanded, "{kind:?} should expand on click");
                assert!(
                    card.height > 36.0,
                    "{kind:?} expanded height should grow, got {}",
                    card.height
                );
                assert!(
                    panel.text_hits.iter().any(|hit| hit.card == ordinal),
                    "{kind:?} expanded card should expose body text"
                );
            }

            click_hit(
                &mut app,
                |hit| matches!(hit, Hit::Expand(i) if *i == ordinal),
            );
            paint(&mut app);
            {
                let panel = app.agent.as_ref().unwrap();
                let card = &panel.conversations[&turn.session].transcript.cards[0];
                assert!(!card.expanded, "{kind:?} should collapse on second click");
                assert!(card.height <= 36.0);
                assert!(panel.text_hits.iter().all(|hit| hit.card != ordinal));
            }
        }
    }

    // Expanding a running command card streams output into the expanded view and stays open on completion.
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(false);
    {
        let panel = app.agent.as_mut().unwrap();
        panel.event(Event::TurnStarted(None, turn.clone()));
        panel.event(Event::Item(
            turn.clone(),
            Item {
                id: "cmd-stream".into(),
                kind: ItemKind::Command,
                text: "cargo test".into(),
                output: String::new(),
                status: "inProgress".into(),
                files: Vec::new(),
                file_stats: Vec::new(),
                cwd: None,
                exit_code: None,
                duration_ms: None,
            },
            false,
        ));
    }
    paint(&mut app);
    let ordinal = app.agent.as_ref().unwrap().conversations[&turn.session]
        .transcript
        .first;
    assert!(
        !app.agent.as_ref().unwrap().conversations[&turn.session]
            .transcript
            .cards[0]
            .expanded
    );
    assert!(
        app.agent.as_ref().unwrap().conversations[&turn.session]
            .transcript
            .cards[0]
            .height
            <= 36.0
    );

    click_hit(
        &mut app,
        |hit| matches!(hit, Hit::Expand(i) if *i == ordinal),
    );
    paint(&mut app);
    assert!(
        app.agent.as_ref().unwrap().conversations[&turn.session]
            .transcript
            .cards[0]
            .expanded
    );
    assert!(
        app.agent.as_ref().unwrap().conversations[&turn.session]
            .transcript
            .cards[0]
            .height
            > 36.0
    );

    app.agent.as_mut().unwrap().event(Event::Delta(
        turn.clone(),
        "cmd-stream".into(),
        DeltaKind::Output,
        "first chunk\n".into(),
    ));
    assert!(
        app.agent.as_ref().unwrap().conversations[&turn.session]
            .transcript
            .cards[0]
            .dirty
    );
    paint(&mut app);
    let expanded_body = app.agent.as_ref().unwrap().conversations[&turn.session]
        .transcript
        .cards[0]
        .layout
        .as_ref()
        .unwrap()
        .selected_text(TextSelection {
            card: ordinal,
            anchor: TextPoint {
                section: 0,
                offset: 0,
            },
            head: TextPoint {
                section: 10,
                offset: usize::MAX,
            },
        });
    assert!(expanded_body.contains("first chunk"));

    app.agent.as_mut().unwrap().event(Event::Item(
        turn.clone(),
        Item {
            id: "cmd-stream".into(),
            kind: ItemKind::Command,
            text: "cargo test".into(),
            output: "first chunk\n".into(),
            status: "completed".into(),
            files: Vec::new(),
            file_stats: Vec::new(),
            cwd: None,
            exit_code: Some(0),
            duration_ms: Some(12),
        },
        true,
    ));
    paint(&mut app);
    assert!(
        app.agent.as_ref().unwrap().conversations[&turn.session]
            .transcript
            .cards[0]
            .expanded
    );

    click_hit(
        &mut app,
        |hit| matches!(hit, Hit::Expand(i) if *i == ordinal),
    );
    paint(&mut app);
    let card = &app.agent.as_ref().unwrap().conversations[&turn.session]
        .transcript
        .cards[0];
    assert!(!card.expanded);
    assert!(card.height <= 36.0);
}

#[test]
fn agent_content_area_switches_cursors_and_selects_inside_code_box_padding() {
    let (mut app, key) = test_panel(0);
    app.agent.as_mut().unwrap().event(Event::Delta(
        key,
        "code".into(),
        DeltaKind::Message,
        "```rust\nlet x = 1;\nlet y = 2;\n```".into(),
    ));
    paint(&mut app);
    let panel = app.agent.as_ref().unwrap();
    let copy_rect = panel
        .hits
        .iter()
        .find_map(|(r, h)| matches!(h, Hit::CopyCode(_)).then_some(*r))
        .expect("copy code button");
    let code_line_hits: Vec<_> = panel
        .text_hits
        .iter()
        .filter(|hit| hit.point.section == 0)
        .collect();
    assert!(!code_line_hits.is_empty());
    let first_line_y = code_line_hits[0].rect.y;
    let first_row_hits: Vec<_> = code_line_hits
        .iter()
        .copied()
        .filter(|hit| (hit.rect.y - first_line_y).abs() < 1.0)
        .collect();
    let first_run = first_row_hits.first().expect("first run");
    let last_run = first_row_hits.last().expect("last run");
    // 代码块首尾片段应分别延伸到左右内框边缘，消除框内留白起选死区。
    assert!(
        first_run.rect.x < first_run.x - 4.0,
        "expected first run on code line to extend into left padding"
    );
    let last_glyph_end = last_run.x + last_run.advances.iter().sum::<f32>();
    assert!(
        last_run.rect.right() > last_glyph_end + 20.0,
        "expected last run on code line to extend into right padding"
    );
    let first_left = first_run.rect.x;
    let text_x = last_run.rect.right() - 6.0;
    let text_y = last_run.rect.y + last_run.rect.h * 0.5;
    let body = panel.rects.body;

    // 悬停在复制按钮上 -> 手形指针。
    app.pointer.cursor_inside = true;
    app.pointer.mouse = (
        copy_rect.x + copy_rect.w * 0.5,
        copy_rect.y + copy_rect.h * 0.5,
    );
    app.update_cursor_icon();
    assert_eq!(app.pointer.cursor_icon, winit::window::CursorIcon::Pointer);

    // 悬停在代码块行尾留白上 -> 工字形文本光标。
    app.pointer.mouse = (text_x, text_y);
    app.update_cursor_icon();
    assert_eq!(app.pointer.cursor_icon, winit::window::CursorIcon::Text);

    // 悬停在空白背景处 -> 默认箭头。
    app.pointer.mouse = (body.x + 2.0, body.y + body.h * 0.5);
    app.update_cursor_icon();
    assert_eq!(app.pointer.cursor_icon, winit::window::CursorIcon::Default);

    // 直接在代码块行尾空白按下拖动到行首留白，应成功选中整行代码。
    assert!(app.agent_click(text_x, text_y));
    app.drag_agent_text(first_left + 2.0, text_y);
    let panel = app.agent.as_mut().unwrap();
    let sel = panel.selection.expect("selection started from box padding");
    let card = panel.transcript().unwrap().card_mut(sel.card).unwrap();
    assert_eq!(
        card.layout.as_ref().unwrap().selected_text(sel),
        "let x = 1;"
    );
}

#[test]
fn task_dock_renders_above_composer_and_toggles_open_state() {
    let (mut app, turn) = test_panel(0);
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnStarted(None, turn.clone()));
    app.agent.as_mut().unwrap().event(Event::Item(
        turn,
        Item {
            id: "\0turn-plan".into(),
            kind: ItemKind::Plan,
            text: "- completed: Inspect runtime\n- completed: Add codec\n- in_progress: Verify tests\n- pending: Ship"
                .into(),
            output: String::new(),
            status: String::new(),
            files: Vec::new(),
            file_stats: Vec::new(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
        },
        false,
    ));
    paint(&mut app);
    let panel = app.agent.as_ref().unwrap();
    let expanded_vp_h = panel.viewport.h;
    let toggle_rect = panel
        .hits
        .iter()
        .find_map(|(r, h)| matches!(h, Hit::ToggleTaskDock).then_some(*r))
        .expect("task dock toggle hit");
    assert!(panel.current().unwrap().task_dock_open);
    assert!(toggle_rect.y >= panel.viewport.bottom());

    // 悬停在任务栏标题上应显示手形指针。
    app.pointer.cursor_inside = true;
    app.pointer.mouse = (
        toggle_rect.x + toggle_rect.w * 0.5,
        toggle_rect.y + toggle_rect.h * 0.5,
    );
    app.update_cursor_icon();
    assert_eq!(app.pointer.cursor_icon, winit::window::CursorIcon::Pointer);

    // 点击折叠任务卡片后，对话视口高度应增加。
    click_hit(&mut app, |h| matches!(h, Hit::ToggleTaskDock));
    paint(&mut app);
    let panel = app.agent.as_ref().unwrap();
    assert!(!panel.current().unwrap().task_dock_open);
    assert!(panel.viewport.h > expanded_vp_h + 40.0);

    // 再次点击重新展开。
    click_hit(&mut app, |h| matches!(h, Hit::ToggleTaskDock));
    paint(&mut app);
    let panel = app.agent.as_ref().unwrap();
    assert!(panel.current().unwrap().task_dock_open);
    assert!((panel.viewport.h - expanded_vp_h).abs() < 1.0);
}

#[test]
fn turn_tools_use_single_flat_scrollable_box_capped_at_five_rows() {
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(false);
    let make_item = |id: &str, kind: ItemKind, text: &str, status: &str| {
        Item {
        id: id.into(),
        kind,
        text: text.into(),
        output: "out line 1\nout line 2\nout line 3\nout line 4\nout line 5\nout line 6\nout line 7\nout line 8".into(),
        status: status.into(),
        files: Vec::new(),
        file_stats: Vec::new(),
        cwd: None,
        exit_code: None,
        duration_ms: None,
    }
    };
    {
        let panel = app.agent.as_mut().unwrap();
        panel.event(Event::TurnStarted(None, turn.clone()));
        panel.event(Event::Item(
            turn.clone(),
            make_item("r1", ItemKind::Read, "/repo/src/a/plan.rs", "completed"),
            true,
        ));
        panel.event(Event::Item(
            turn.clone(),
            make_item("r2", ItemKind::Read, "/repo/src/b/plan.rs", "completed"),
            true,
        ));
        // Commentary must stay outside the tool box.
        panel.event(Event::Item(
            turn.clone(),
            make_item("m1", ItemKind::Message, "intermediate note", "completed"),
            true,
        ));
        for i in 1..=5 {
            panel.event(Event::Item(
                turn.clone(),
                make_item(
                    &format!("c{i}"),
                    ItemKind::Command,
                    &format!("echo {i}"),
                    "completed",
                ),
                true,
            ));
        }
    }
    paint(&mut app);

    let (box_rect, c1_ordinal) = {
        let panel = app.agent.as_ref().unwrap();
        let chat = &panel.conversations[&turn.session].transcript;
        let ids: Vec<&str> = chat.cards.iter().map(|c| c.item.id.as_str()).collect();
        assert_eq!(ids, vec!["r1", "r2", "m1", "c1", "c2", "c3", "c4", "c5"]);
        // r1 owns the single flat tool box with all 7 tools; m1 stays outside.
        let info = chat.cards[0].tool_box_head.as_ref().expect("tool box head");
        assert_eq!(info.members, vec![0, 1, 3, 4, 5, 6, 7]);
        assert!(!chat.cards[0].in_tool_box);
        assert!(chat.cards[1].in_tool_box);
        assert!(chat.cards[2].tool_box_head.is_none() && !chat.cards[2].in_tool_box);
        assert!(chat.cards[3].in_tool_box);
        // Duplicate filenames remain disambiguated.
        assert_eq!(chat.cards[0].short_path.as_deref(), Some("a/plan.rs"));
        assert_eq!(chat.cards[1].short_path.as_deref(), Some("b/plan.rs"));
        // Height capped at 5 rows and defaults to showing the latest 5 tools.
        let expected_h = crate::app::agent::TOOL_BOX_MAX_HEIGHT;
        let visible_h = chat.cards[0].display_height() - crate::app::agent::PROCESS_ROW;
        assert!((visible_h - expected_h).abs() < 0.5);
        let mut scroll = *chat.tool_box_scrolls.get(&turn).expect("tool box scroll");
        assert!(scroll.follow_bottom);
        assert!(scroll.max_scroll > 0.0);
        assert!((scroll.offset - scroll.max_scroll).abs() < 0.5);
        // 工具框滚动条默认不展现，仅在鼠标滚动时出现。
        assert_eq!(scroll.scrollbar_opacity(Instant::now(), false), 0.0);
        assert_eq!(panel.tool_scroll_hits.len(), 1);
        (panel.tool_scroll_hits[0].0, chat.first + 3)
    };

    // Scrolling up inside the tool box pauses follow_bottom and reveals its scrollbar.
    assert!(app.scroll_agent(box_rect.x + 10.0, box_rect.y + 10.0, 0.0, -60.0));
    paint(&mut app);
    let mut scroll_after = app.agent.as_ref().unwrap().conversations[&turn.session]
        .transcript
        .tool_box_scrolls[&turn];
    assert!(!scroll_after.follow_bottom);
    assert!(scroll_after.offset < scroll_after.max_scroll);
    assert!(scroll_after.scrollbar_opacity(Instant::now(), false) > 0.0);
    assert_eq!(
        scroll_after.scrollbar_opacity(Instant::now() + Duration::from_secs(2), false),
        0.0
    );

    // Expanding a tool inside the box grows the 5-row box by the card's expanded height,
    // capped at TOOL_BOX_EXPANDED_MAX_HEIGHT so a single expansion never grows unboundedly.
    click_hit(
        &mut app,
        |h| matches!(h, Hit::Expand(ord) if *ord == c1_ordinal),
    );
    paint(&mut app);
    {
        let chat = &app.agent.as_ref().unwrap().conversations[&turn.session].transcript;
        let visible_h = chat.cards[0].display_height() - crate::app::agent::PROCESS_ROW;
        assert!(chat.cards[3].expanded);
        let extra = (chat.cards[3].height - crate::app::agent::TOOL_BOX_ROW_HEIGHT).max(0.0);
        assert!(extra > 0.0);
        let expected = (crate::app::agent::TOOL_BOX_MAX_HEIGHT + extra)
            .min(crate::app::agent::TOOL_BOX_EXPANDED_MAX_HEIGHT);
        assert!((visible_h - expected).abs() < 0.5);
        assert!(visible_h > crate::app::agent::TOOL_BOX_MAX_HEIGHT);
    }

    // A very tall expanded tool card still respects the upper cap TOOL_BOX_EXPANDED_MAX_HEIGHT.
    {
        let panel = app.agent.as_mut().unwrap();
        let chat = &mut panel
            .conversations
            .get_mut(&turn.session)
            .unwrap()
            .transcript;
        chat.cards[3].item.output = (0..60).map(|i| format!("line {i}\n")).collect();
        chat.cards[3].show_all_output = true;
        chat.cards[3].dirty = true;
        chat.mark_groups_dirty();
    }
    paint(&mut app);
    {
        let chat = &app.agent.as_ref().unwrap().conversations[&turn.session].transcript;
        let visible_h = chat.cards[0].display_height() - crate::app::agent::PROCESS_ROW;
        assert!(
            chat.cards[3].height - crate::app::agent::TOOL_BOX_ROW_HEIGHT
                > crate::app::agent::TOOL_BOX_EXPANDED_MAX_EXTRA
        );
        assert!((visible_h - crate::app::agent::TOOL_BOX_EXPANDED_MAX_HEIGHT).abs() < 0.5);
    }

    // Collapsing the expanded tool restores the 5-row height cap.
    click_hit(
        &mut app,
        |h| matches!(h, Hit::Expand(ord) if *ord == c1_ordinal),
    );
    paint(&mut app);
    let chat = &app.agent.as_ref().unwrap().conversations[&turn.session].transcript;
    let visible_h = chat.cards[0].display_height() - crate::app::agent::PROCESS_ROW;
    assert!(!chat.cards[3].expanded);
    assert!((visible_h - crate::app::agent::TOOL_BOX_MAX_HEIGHT).abs() < 0.5);
}

#[test]
fn short_user_message_bubble_has_no_minimum_width_padding() {
    let (mut app, turn) = test_panel(0);
    {
        let panel = app.agent.as_mut().unwrap();
        panel.event(Event::TurnStarted(None, turn.clone()));
        panel.event(Event::Item(
            turn.clone(),
            Item {
                id: "u1".into(),
                kind: ItemKind::User,
                text: "可以".into(),
                output: String::new(),
                status: "completed".into(),
                files: Vec::new(),
                file_stats: Vec::new(),
                cwd: None,
                exit_code: None,
                duration_ms: None,
            },
            true,
        ));
    }
    paint(&mut app);
    let panel = app.agent.as_ref().unwrap();
    let chat = &panel.conversations[&turn.session].transcript;
    let user_hits: Vec<_> = panel
        .text_hits
        .iter()
        .filter(|h| h.card == chat.first)
        .collect();
    assert_eq!(
        user_hits.len(),
        1,
        "expected short user message on one line; cards={}, hits={:?}, card0_h={}",
        chat.cards.len(),
        panel
            .text_hits
            .iter()
            .map(|h| (h.card, h.rect))
            .collect::<Vec<_>>(),
        chat.cards[0].height,
    );
    let text_w = user_hits[0].rect.w;
    assert!(
        text_w > 0.0 && text_w < 50.0,
        "expected short user bubble text rect width < 50.0 (total bubble < 80.0), got {text_w}"
    );
}

#[test]
fn toggling_tool_box_or_group_cancels_smooth_follow_for_instant_display() {
    let (mut app, turn) = test_panel(0);
    let make_item = |id: &str, kind: ItemKind, text: &str, status: &str| Item {
        id: id.into(),
        kind,
        text: text.into(),
        output: String::new(),
        status: status.into(),
        files: Vec::new(),
        file_stats: Vec::new(),
        cwd: None,
        exit_code: None,
        duration_ms: None,
    };
    {
        let panel = app.agent.as_mut().unwrap();
        panel.event(Event::TurnStarted(None, turn.clone()));
        panel.event(Event::Item(
            turn.clone(),
            make_item("c1", ItemKind::Command, "echo hi", "completed"),
            true,
        ));
        panel.event(Event::Item(
            turn.clone(),
            make_item("c2", ItemKind::Command, "echo bye", "completed"),
            true,
        ));
    }
    paint(&mut app);

    let c1_ordinal = {
        let panel = app.agent.as_mut().unwrap();
        let chat = &mut panel
            .conversations
            .get_mut(&turn.session)
            .unwrap()
            .transcript;
        let idx = chat.cards.iter().position(|c| c.item.id == "c1").unwrap();
        chat.first + idx
    };

    {
        let panel = app.agent.as_mut().unwrap();
        let chat = &mut panel
            .conversations
            .get_mut(&turn.session)
            .unwrap()
            .transcript;
        chat.follow_smooth = true;
        chat.follow_animating = true;
        chat.follow_pos = Some((chat.first, 0.0));
    }
    click_hit(
        &mut app,
        |h| matches!(h, Hit::Expand(ord) if *ord == c1_ordinal),
    );
    {
        let panel = app.agent.as_mut().unwrap();
        let chat = &mut panel
            .conversations
            .get_mut(&turn.session)
            .unwrap()
            .transcript;
        assert!(!chat.follow_smooth);
        assert!(!chat.follow_animating);
        assert!(chat.follow_pos.is_none());
    }
    paint(&mut app);

    {
        let panel = app.agent.as_mut().unwrap();
        let chat = &mut panel
            .conversations
            .get_mut(&turn.session)
            .unwrap()
            .transcript;
        chat.follow_smooth = true;
        chat.follow_animating = true;
        chat.follow_pos = Some((chat.first, 0.0));
    }
    click_hit(
        &mut app,
        |h| matches!(h, Hit::ToggleProcess(ord) if *ord == c1_ordinal),
    );
    {
        let panel = app.agent.as_ref().unwrap();
        let chat = &panel.conversations[&turn.session].transcript;
        assert!(!chat.follow_smooth);
        assert!(!chat.follow_animating);
        assert!(chat.follow_pos.is_none());
    }
}

#[test]
fn wheel_scrolls_transcript_from_side_margins_of_main_workspace() {
    let (mut app, turn) = test_panel(0);
    app.config.agent_content_max_width = Some(300);
    {
        let panel = app.agent.as_mut().unwrap();
        panel.rects.body = Rect::new(0.0, 0.0, 900.0, 420.0);
        for i in 0..24 {
            panel.event(Event::Item(
                turn.clone(),
                Item {
                    id: format!("m-{i}"),
                    kind: ItemKind::Message,
                    text: format!("Line {i}: padding text to overflow viewport"),
                    output: String::new(),
                    status: "completed".into(),
                    files: Vec::new(),
                    file_stats: Vec::new(),
                    cwd: None,
                    exit_code: None,
                    duration_ms: None,
                },
                true,
            ));
        }
    }
    paint(&mut app);

    let (left_margin, right_margin, before_anchor) = {
        let panel = app.agent.as_ref().unwrap();
        assert!(
            panel.viewport.x > 50.0,
            "expected centered viewport with left margin"
        );
        assert!(
            panel.rects.body.right() - panel.viewport.right() > 50.0,
            "expected centered viewport with right margin"
        );
        let y = panel.viewport.y + panel.viewport.h * 0.5;
        let left = (panel.rects.body.x + 8.0, y);
        let right = (panel.rects.body.right() - 8.0, y);
        let anchor = panel.conversations[&turn.session].transcript.anchor;
        (left, right, anchor)
    };
    assert!(before_anchor.is_none());

    assert!(app.scroll_agent(left_margin.0, left_margin.1, 0.0, -120.0));
    paint(&mut app);
    let after_left = app.agent.as_ref().unwrap().conversations[&turn.session]
        .transcript
        .anchor;
    assert!(
        after_left.is_some(),
        "scrolling in left margin should scroll transcript"
    );

    assert!(app.scroll_agent(right_margin.0, right_margin.1, 0.0, -120.0));
    paint(&mut app);
    let after_right = app.agent.as_ref().unwrap().conversations[&turn.session]
        .transcript
        .anchor;
    assert!(
        after_right.unwrap().0 < after_left.unwrap().0
            || (after_right.unwrap().0 == after_left.unwrap().0
                && after_right.unwrap().1 < after_left.unwrap().1),
        "scrolling in right margin should scroll transcript further up"
    );
}

#[test]
fn core_theme_palette_baseline_is_preserved() {
    let night = &winc_theme::WINC_NIGHT;
    assert_eq!(night.frame_bg, cpui_render::Color::hex(0x15171C));
    assert_eq!(night.editor_bg, cpui_render::Color::hex(0x1B1E24));
    assert_eq!(night.sidebar_bg, cpui_render::Color::hex(0x1B1E24));
    assert_eq!(night.popup_bg, cpui_render::Color::hex(0x23272E));
    assert_eq!(night.accent, cpui_render::Color::hex(0x78AEF2));
    assert_eq!(night.accent_fill, cpui_render::Color::hex(0x3D6FC4));

    let day = &winc_theme::WINC_DAY;
    assert_eq!(day.frame_bg, cpui_render::Color::hex(0xE9EBEF));
    assert_eq!(day.editor_bg, cpui_render::Color::hex(0xFBFBFC));
    assert_eq!(day.sidebar_bg, cpui_render::Color::hex(0xFBFBFC));
    assert_eq!(day.accent, cpui_render::Color::hex(0x2B66D2));
}

#[test]
fn execution_process_uses_stepped_scrolling_below_and_above_threshold() {
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(true);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.event(Event::Delta(
        turn.clone(),
        "tool".into(),
        DeltaKind::Output,
        "running".into(),
    ));
    panel.event(Event::Delta(
        turn.clone(),
        "progress".into(),
        DeltaKind::Commentary,
        "Progress line\n".repeat(40),
    ));
    paint(&mut app);
    let initial = app
        .agent
        .as_mut()
        .unwrap()
        .transcript()
        .unwrap()
        .follow_pos
        .unwrap();

    // Small growth (< PROCESS_STEP_MIN) should hold the viewport still during execution.
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn.clone(),
        "progress".into(),
        DeltaKind::Commentary,
        "\nOne more line".into(),
    ));
    paint(&mut app);
    {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        assert_eq!(chat.follow_pos.unwrap(), initial);
        assert!(!chat.follow_stepping);
        assert!(!chat.follow_animating);
    }

    // Large growth (>= step threshold) triggers stepped gliding toward bottom.
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn,
        "progress".into(),
        DeltaKind::Commentary,
        "\n\nBurst line".repeat(20),
    ));
    paint(&mut app);
    let chat = app.agent.as_mut().unwrap().transcript().unwrap();
    assert!(chat.follow_stepping);
    assert!(chat.follow_animating);
    let after = chat.follow_pos.unwrap();
    assert!(after.0 > initial.0 || after.1 > initial.1);
}

#[test]
fn final_answer_reading_mode_pins_top_and_allows_jumping_to_bottom() {
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(true);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.event(Event::Delta(
        turn.clone(),
        "progress".into(),
        DeltaKind::Commentary,
        "Checking repository files.\n\n".repeat(30),
    ));
    panel.event(Event::Delta(
        turn.clone(),
        "tool".into(),
        DeltaKind::Output,
        "tool output".into(),
    ));
    // Paint expanded process first so process_was_visible is true.
    paint(&mut app);

    // Final answer arrives while the turn is still running.
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn.clone(),
        "final".into(),
        DeltaKind::Message,
        "Opening line of final answer.".into(),
    ));
    paint(&mut app);
    {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        assert!(chat.reading_anchor.is_some());
        assert!(chat.process_animating);
        assert!(chat.reading_animating);
    }
    assert!(app.agent_animating());

    // Finish collapse animation: viewport settles at leader (PROCESS_ROW at top).
    {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        chat.cards[0].process_collapse = Some(super::super::animation::Clock::frozen(
            PROCESS_COLLAPSE,
            PROCESS_COLLAPSE,
        ));
    }
    paint(&mut app);
    let leader_ordinal = app.agent.as_mut().unwrap().transcript().unwrap().first;
    assert_eq!(
        app.agent.as_mut().unwrap().transcript().unwrap().follow_pos,
        Some((leader_ordinal, 0.0))
    );

    // Stream a long final answer: top stays pinned and Follow button appears.
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn,
        "final".into(),
        DeltaKind::Message,
        "\n\nMore answer content.".repeat(60),
    ));
    paint(&mut app);
    let panel = app.agent.as_ref().unwrap();
    let follow_hit = panel
        .hits
        .iter()
        .find_map(|(rect, hit)| matches!(hit, Hit::Follow).then_some(*rect));
    assert!(
        follow_hit.is_some(),
        "Follow button should appear when final answer overflows below reading viewport"
    );
    assert_eq!(
        app.agent.as_mut().unwrap().transcript().unwrap().follow_pos,
        Some((leader_ordinal, 0.0))
    );

    // Clicking Follow exits reading mode and stays at bottom without re-anchoring.
    let rect = follow_hit.unwrap();
    assert!(app.agent_click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0));
    paint(&mut app);
    let chat = app.agent.as_mut().unwrap().transcript().unwrap();
    assert!(chat.reading_anchor.is_none());
    assert!(chat.anchor.is_none());
}

#[test]
fn acp_intermediate_message_followed_by_tool_exits_reading_mode() {
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(false);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.event(Event::Delta(
        turn.clone(),
        "tool1".into(),
        DeltaKind::Output,
        "first tool".into(),
    ));
    paint(&mut app);

    // Intermediate note arrives as Message -> enters reading mode.
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn.clone(),
        "note".into(),
        DeltaKind::Message,
        "Let me check one more file.".into(),
    ));
    paint(&mut app);
    assert!(
        app.agent
            .as_mut()
            .unwrap()
            .transcript()
            .unwrap()
            .reading_anchor
            .is_some()
    );

    // Another tool arrives -> note is demoted to Commentary and reading mode exits cleanly.
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn.clone(),
        "tool2".into(),
        DeltaKind::Output,
        "second tool".into(),
    ));
    paint(&mut app);
    {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        assert!(chat.reading_anchor.is_none());
        assert_eq!(chat.cards[1].item.kind, ItemKind::Commentary);
    }

    // Real final answer arrives -> re-enters reading mode cleanly.
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn,
        "final".into(),
        DeltaKind::Message,
        "All done.".into(),
    ));
    paint(&mut app);
    assert!(
        app.agent
            .as_mut()
            .unwrap()
            .transcript()
            .unwrap()
            .reading_anchor
            .is_some()
    );
}

#[test]
fn continuing_conversation_from_reading_mode_scrolls_forward_without_snapping() {
    let (mut app, turn1) = test_panel(0);
    app.config.ui_animations = Some(true);
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn1.clone(),
        "tool1".into(),
        DeltaKind::Output,
        "tool output".into(),
    ));
    paint(&mut app);
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn1.clone(),
        "final1".into(),
        DeltaKind::Message,
        "\n\nLong final answer paragraph.".repeat(40),
    ));
    paint(&mut app);
    {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        chat.cards[0].process_collapse = Some(super::super::animation::Clock::frozen(
            PROCESS_COLLAPSE,
            PROCESS_COLLAPSE,
        ));
    }
    paint(&mut app);
    let reading_pos = {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        assert!(chat.reading_anchor.is_some());
        chat.follow_pos.unwrap()
    };

    // Simulate sending a follow-up message (triggers continue_follow_on_send)
    // and appending the new turn's user card.
    {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        chat.continue_follow_on_send();
        assert!(chat.reading_anchor.is_none());
        assert!(chat.anchor.is_none());
        assert_eq!(chat.follow_pos, Some(reading_pos));
        assert!(chat.follow_smooth);
    }
    let turn2 = TurnKey {
        session: turn1.session.clone(),
        turn: "t2".into(),
    };
    app.agent.as_mut().unwrap().event(Event::Item(
        turn2,
        Item {
            id: "u2".into(),
            kind: ItemKind::User,
            text: "Follow up question".into(),
            output: String::new(),
            status: "completed".into(),
            files: Vec::new(),
            file_stats: Vec::new(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
        },
        true,
    ));
    paint(&mut app);
    let (after_pos, animating, bottom) = {
        let panel = app.agent.as_mut().unwrap();
        let h = panel.viewport.h;
        let chat = panel.transcript().unwrap();
        let (b_row, b_off) = chat.bottom(h);
        (
            chat.follow_pos.unwrap(),
            chat.follow_animating,
            (chat.first + b_row, b_off),
        )
    };
    assert!(
        animating,
        "follow-up turn should smoothly glide downward instead of snapping to bottom"
    );
    assert!(
        after_pos.0 < bottom.0 || (after_pos.0 == bottom.0 && after_pos.1 < bottom.1),
        "should not jump instantly to the bottom ({after_pos:?} vs {bottom:?})"
    );
}

#[test]
fn short_reading_mode_follow_up_stays_pinned_until_content_overflows() {
    let (mut app, turn0) = test_panel(0);
    app.config.ui_animations = Some(true);
    let session = turn0.session.clone();
    // Seed tall earlier history so real bottom sits well above turn1's leader.
    app.agent.as_mut().unwrap().event(Event::Item(
        turn0,
        Item {
            id: "old".into(),
            kind: ItemKind::Message,
            text: "\n\nEarlier history paragraph.".repeat(40),
            output: String::new(),
            status: "completed".into(),
            files: Vec::new(),
            file_stats: Vec::new(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
        },
        true,
    ));
    let turn1 = TurnKey {
        session: session.clone(),
        turn: "t1".into(),
    };
    app.agent.as_mut().unwrap().event(Event::Item(
        turn1.clone(),
        Item {
            id: "u1".into(),
            kind: ItemKind::User,
            text: "First question".into(),
            output: String::new(),
            status: "completed".into(),
            files: Vec::new(),
            file_stats: Vec::new(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
        },
        true,
    ));
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn1.clone(),
        "tool1".into(),
        DeltaKind::Output,
        "tool output".into(),
    ));
    paint(&mut app);
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn1.clone(),
        "final1".into(),
        DeltaKind::Message,
        "Short final answer.".into(),
    ));
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnEnded(turn1, TurnStatus::Completed));
    paint(&mut app);
    {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        let leader = chat.reading_anchor.as_ref().unwrap().1 - chat.first;
        chat.cards[leader].process_collapse = Some(super::super::animation::Clock::frozen(
            PROCESS_COLLAPSE,
            PROCESS_COLLAPSE,
        ));
    }
    paint(&mut app);
    let reading_pos = {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        assert!(chat.reading_anchor.is_some());
        chat.follow_pos.unwrap()
    };

    // Simulate sending a follow-up while `running` is still None (before TurnStarted).
    {
        let panel = app.agent.as_mut().unwrap();
        assert!(panel.current().unwrap().running.is_none());
        let chat = panel.transcript().unwrap();
        chat.continue_follow_on_send();
        assert!(chat.follow_forward_only);
        // Simulate a multi-line composer shrinking on submit (height changes, width stays same).
        if let Some((w, h)) = chat.follow_layout {
            chat.follow_layout = Some((w, (h - 24.0).max(1.0)));
        }
    }
    paint(&mut app);
    {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        assert_eq!(
            chat.follow_pos,
            Some(reading_pos),
            "should stay pinned before TurnStarted instead of snapping back into history"
        );
        assert!(chat.follow_forward_only);
    }

    // Downward wheel scroll while trailing space is visible must not jump backwards.
    {
        let panel = app.agent.as_mut().unwrap();
        let h = panel.viewport.h;
        let chat = panel.transcript().unwrap();
        chat.scroll(40.0, h);
        assert!(chat.anchor.is_none());
        assert!(chat.follow_forward_only);
        assert_eq!(chat.follow_pos, Some(reading_pos));
    }

    // New turn arrives with a short user message + short reply and finishes while still short.
    let turn2 = TurnKey {
        session,
        turn: "t2".into(),
    };
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnStarted(None, turn2.clone()));
    app.agent.as_mut().unwrap().event(Event::Item(
        turn2.clone(),
        Item {
            id: "u2".into(),
            kind: ItemKind::User,
            text: "Short follow up".into(),
            output: String::new(),
            status: "completed".into(),
            files: Vec::new(),
            file_stats: Vec::new(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
        },
        true,
    ));
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn2.clone(),
        "r2".into(),
        DeltaKind::Message,
        "Short reply.".into(),
    ));
    paint(&mut app);
    assert_eq!(
        app.agent.as_mut().unwrap().transcript().unwrap().follow_pos,
        Some(reading_pos)
    );
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnEnded(turn2.clone(), TurnStatus::Completed));
    paint(&mut app);
    {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        assert_eq!(
            chat.follow_pos,
            Some(reading_pos),
            "ending a short follow-up turn should not rewind back to earlier history"
        );
        assert!(chat.follow_forward_only);
    }

    // Once new content overflows past the viewport, hold clears and smooth follow glides forward.
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn2,
        "r2".into(),
        DeltaKind::Message,
        "\n\nOverflow paragraph.".repeat(40),
    ));
    paint(&mut app);
    {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        assert!(!chat.follow_forward_only);
        assert!(chat.follow_animating);
    }
}

#[test]
fn short_reading_mode_follow_up_holds_without_animations_and_up_scroll_releases() {
    let (mut app, turn0) = test_panel(0);
    app.config.ui_animations = Some(false);
    let session = turn0.session.clone();
    app.agent.as_mut().unwrap().event(Event::Item(
        turn0,
        Item {
            id: "old".into(),
            kind: ItemKind::Message,
            text: "\n\nEarlier history paragraph.".repeat(40),
            output: String::new(),
            status: "completed".into(),
            files: Vec::new(),
            file_stats: Vec::new(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
        },
        true,
    ));
    let turn1 = TurnKey {
        session: session.clone(),
        turn: "t1".into(),
    };
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn1.clone(),
        "tool1".into(),
        DeltaKind::Output,
        "tool output".into(),
    ));
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn1.clone(),
        "final1".into(),
        DeltaKind::Message,
        "Short final answer.".into(),
    ));
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnEnded(turn1, TurnStatus::Completed));
    paint(&mut app);
    let reading_pos = {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        assert!(chat.reading_anchor.is_some());
        chat.follow_pos.unwrap()
    };

    // Push a new short turn directly (covers Transcript::push exit path as well).
    let turn2 = TurnKey {
        session,
        turn: "t2".into(),
    };
    app.agent.as_mut().unwrap().event(Event::Item(
        turn2,
        Item {
            id: "u2".into(),
            kind: ItemKind::User,
            text: "Another short follow up".into(),
            output: String::new(),
            status: "completed".into(),
            files: Vec::new(),
            file_stats: Vec::new(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
        },
        true,
    ));
    paint(&mut app);
    {
        let panel = app.agent.as_mut().unwrap();
        let h = panel.viewport.h;
        let chat = panel.transcript().unwrap();
        assert_eq!(chat.follow_pos, Some(reading_pos));
        assert!(chat.follow_forward_only);

        // Scrolling upward explicitly releases the hold and anchors at the scrolled position.
        chat.scroll(-40.0, h);
        assert!(chat.anchor.is_some());
        assert!(!chat.follow_forward_only);
    }
}
