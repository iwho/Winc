//! ADE Bot lightweight implementation confirmation popup tests.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use winc_agent::{
    Approval, ApprovalDecision, ApprovalKind, Command, DeltaKind, Elicitation, ElicitationField,
    ElicitationFieldKind, Event, Item, ItemKind, PermissionMode, Session, TurnKey, TurnStatus,
};
use winit::event::Ime;

use super::{RecordingProvider, click_hit};
use crate::app::agent::panel::{
    ADE_CONFIRM_ACCEPT_TEXT, ADE_CONFIRM_CANCEL_TEXT, ADE_CONFIRM_QUESTION, Connection,
    Conversation, Hit, ends_with_ade_confirm_question,
};
use crate::app::snapshot::{blank_app, paint};
use crate::app::{App, Focus};

type RecordedCommands = Rc<RefCell<Vec<(u64, Command)>>>;

fn make_session(id: &str) -> Session {
    Session {
        id: id.into(),
        cwd: PathBuf::from("/project"),
        title: "ADE 架构师会话".into(),
        model: None,
        effort: None,
        updated_at: None,
    }
}

fn setup_ade_bot_app(
    bot_id: Option<&str>,
    session_id: &str,
    dark: bool,
) -> (App, RecordedCommands) {
    let mut app = blank_app(dark);
    app.toggle_agent();
    let (provider, commands, _events) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.standalone = true;
    panel.connection = Connection::Ready;
    panel.provider = Some(Box::new(provider));
    panel.owner_bot_id = bot_id.map(str::to_owned);
    panel.workspace_prompt_required = false;
    panel.error = None;
    let mut conv = Conversation::new(make_session(session_id));
    conv.bot_id = bot_id.map(str::to_owned);
    conv.loaded = true;
    conv.system_prompt_sent = true;
    panel.conversations.insert(session_id.into(), conv);
    panel.selected = Some(session_id.into());
    app.focus = Focus::Agent;
    app.relayout();
    (app, commands)
}

fn push_completed_assistant(app: &mut App, session_id: &str, turn_id: &str, item_id: &str, text: &str) {
    let turn = TurnKey {
        session: session_id.into(),
        turn: turn_id.into(),
    };
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.event(Event::Item(
        turn.clone(),
        Item {
            id: item_id.into(),
            kind: ItemKind::Message,
            text: text.into(),
            output: String::new(),
            files: Vec::new(),
            file_stats: Vec::new(),
            status: "completed".into(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
        },
        true,
    ));
    panel.event(Event::TurnEnded(turn, TurnStatus::Completed));
}

fn push_item(
    app: &mut App,
    session_id: &str,
    turn_id: &str,
    item_id: &str,
    kind: ItemKind,
    text: &str,
    done: bool,
) {
    let turn = TurnKey {
        session: session_id.into(),
        turn: turn_id.into(),
    };
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::Item(
        turn,
        Item {
            id: item_id.into(),
            kind,
            text: text.into(),
            output: String::new(),
            files: Vec::new(),
            file_stats: Vec::new(),
            status: if done { "completed" } else { "in_progress" }.into(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
        },
        done,
    ));
}

fn confirm_hit_rects(app: &App) -> (Option<cpui_render::Rect>, Option<cpui_render::Rect>) {
    let panel = app.agent.as_ref().unwrap();
    let cancel = panel
        .hits
        .iter()
        .find_map(|(rect, hit)| matches!(hit, Hit::AdeConfirmCancel).then_some(*rect));
    let accept = panel
        .hits
        .iter()
        .find_map(|(rect, hit)| matches!(hit, Hit::AdeConfirmAccept).then_some(*rect));
    (cancel, accept)
}

#[test]
fn ade_confirm_question_matcher_triggers_and_excludes_precisely() {
    // Triggers
    assert!(ends_with_ade_confirm_question(ADE_CONFIRM_QUESTION));
    assert!(ends_with_ade_confirm_question(
        "### 实施计划\n1. 修改面板状态\n2. 新增定向测试\n\n确认按以上方案实施吗？"
    ));
    assert!(ends_with_ade_confirm_question(
        "方案如下：\r\n- A\r\n- B\r\n确认按以上方案实施吗？   \r\n\r\n"
    ));
    assert!(ends_with_ade_confirm_question(
        "```rust\nfn demo() {}\n```\n\n确认按以上方案实施吗？"
    ));
    assert!(ends_with_ade_confirm_question(
        "> 历史引用\n\n确认按以上方案实施吗？"
    ));

    // Exclusions: quotes, code blocks, indented code, list continuations, inline code, prose
    assert!(!ends_with_ade_confirm_question(""));
    assert!(!ends_with_ade_confirm_question("   \n\n  "));
    assert!(!ends_with_ade_confirm_question("> 确认按以上方案实施吗？"));
    assert!(!ends_with_ade_confirm_question(
        "> 引用上文\n确认按以上方案实施吗？"
    ));
    assert!(!ends_with_ade_confirm_question(
        "```text\n确认按以上方案实施吗？\n```"
    ));
    assert!(!ends_with_ade_confirm_question(
        "~~~md\n确认按以上方案实施吗？\n~~~"
    ));
    assert!(!ends_with_ade_confirm_question(
        "```text\n确认按以上方案实施吗？"
    ));
    assert!(!ends_with_ade_confirm_question(
        "````md\n```\n确认按以上方案实施吗？\n```"
    ));
    assert!(!ends_with_ade_confirm_question("    确认按以上方案实施吗？"));
    assert!(!ends_with_ade_confirm_question("\t确认按以上方案实施吗？"));
    assert!(!ends_with_ade_confirm_question("- 确认按以上方案实施吗？"));
    assert!(!ends_with_ade_confirm_question(
        "- 列表项\n  确认按以上方案实施吗？"
    ));
    assert!(!ends_with_ade_confirm_question("`确认按以上方案实施吗？`"));
    assert!(!ends_with_ade_confirm_question(
        "当出现「确认按以上方案实施吗？」时请留意。"
    ));
    assert!(!ends_with_ade_confirm_question(
        "请回复：确认按以上方案实施吗？"
    ));
    assert!(!ends_with_ade_confirm_question(
        "确认按以上方案实施吗？\n补充说明请另行告知。"
    ));
    assert!(!ends_with_ade_confirm_question(
        "普通聊天回复，没有确认问句。"
    ));
    assert!(!ends_with_ade_confirm_question(
        "**确认按以上方案实施吗？**"
    ));
}

#[test]
fn ade_confirm_scope_streaming_and_old_reply_exclusions() {
    // 1. Non-ADE / classic session never triggers.
    let (mut classic_app, _) = setup_ade_bot_app(None, "s-classic", false);
    push_completed_assistant(
        &mut classic_app,
        "s-classic",
        "t1",
        "m1",
        ADE_CONFIRM_QUESTION,
    );
    assert!(classic_app.agent.as_ref().unwrap().active_ade_confirm().is_none());

    // 2. Cross-bot mismatch never triggers.
    let (mut mismatch_app, _) = setup_ade_bot_app(Some("architect"), "s-bot", false);
    mismatch_app
        .agent
        .as_mut()
        .unwrap()
        .conversations
        .get_mut("s-bot")
        .unwrap()
        .bot_id = Some("other-bot".into());
    push_completed_assistant(&mut mismatch_app, "s-bot", "t1", "m1", ADE_CONFIRM_QUESTION);
    assert!(mismatch_app.agent.as_ref().unwrap().active_ade_confirm().is_none());

    // 3. Streaming turn does not trigger until TurnEnded(Completed).
    let (mut app, _) = setup_ade_bot_app(Some("architect"), "s-bot", false);
    let turn = TurnKey {
        session: "s-bot".into(),
        turn: "t-stream".into(),
    };
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnStarted(None, turn.clone()));
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn.clone(),
        "m-stream".into(),
        DeltaKind::Message,
        ADE_CONFIRM_QUESTION.into(),
    ));
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_none());

    // Complete turn -> now triggers.
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnEnded(turn, TurnStatus::Completed));
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_some());

    // 4. Failed / interrupted turn does not trigger.
    let failed_turn = TurnKey {
        session: "s-bot".into(),
        turn: "t-fail".into(),
    };
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnStarted(None, failed_turn.clone()));
    push_item(
        &mut app,
        "s-bot",
        "t-fail",
        "m-fail",
        ItemKind::Message,
        ADE_CONFIRM_QUESTION,
        true,
    );
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnEnded(failed_turn, TurnStatus::Failed));
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_none());

    // 5. Commentary card never triggers.
    let comm_turn = TurnKey {
        session: "s-bot".into(),
        turn: "t-comm".into(),
    };
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnStarted(None, comm_turn.clone()));
    push_item(
        &mut app,
        "s-bot",
        "t-comm",
        "m-comm",
        ItemKind::Commentary,
        ADE_CONFIRM_QUESTION,
        true,
    );
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnEnded(comm_turn, TurnStatus::Completed));
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_none());

    // 6. Buffered stream deltas block triggering even if previous card was completed.
    push_completed_assistant(&mut app, "s-bot", "t-ok", "m-ok", ADE_CONFIRM_QUESTION);
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_some());
    app.agent
        .as_mut()
        .unwrap()
        .conversations
        .get_mut("s-bot")
        .unwrap()
        .transcript
        .enqueue_delta(
            TurnKey {
                session: "s-bot".into(),
                turn: "t-ok".into(),
            },
            "m-ok".into(),
            DeltaKind::Message,
            "\n补充".into(),
        );
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_none());
    app.agent
        .as_mut()
        .unwrap()
        .conversations
        .get_mut("s-bot")
        .unwrap()
        .transcript
        .stream_queue
        .clear();
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_some());

    // 7. Old reply followed by a newer user message does not trigger.
    push_item(
        &mut app,
        "s-bot",
        "t-ok",
        "u-after",
        ItemKind::User,
        "稍等，我再看一眼",
        true,
    );
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_none());
}

#[test]
fn ade_confirm_switches_cleanly_across_sessions() {
    let (mut app, _) = setup_ade_bot_app(Some("architect"), "s-a", false);
    {
        let panel = app.agent.as_mut().unwrap();
        let mut conv_b = Conversation::new(make_session("s-b"));
        conv_b.bot_id = Some("architect".into());
        conv_b.loaded = true;
        panel.conversations.insert("s-b".into(), conv_b);
    }
    push_completed_assistant(&mut app, "s-a", "t1", "m1", ADE_CONFIRM_QUESTION);
    push_completed_assistant(&mut app, "s-b", "t1", "m1", "这是普通回复。");

    assert_eq!(
        app.agent
            .as_ref()
            .unwrap()
            .active_ade_confirm()
            .map(|k| k.session),
        Some("s-a".into())
    );

    // Switch to s-b -> hidden.
    app.agent.as_mut().unwrap().select("s-b".into());
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_none());

    // Switch back to s-a -> shown again.
    app.agent.as_mut().unwrap().select("s-a".into());
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_some());

    // Dismiss s-a by typing -> stays hidden across session switch.
    app.edit_field(|f| f.insert("我先补充一点"));
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_none());
    app.agent.as_mut().unwrap().select("s-b".into());
    app.agent.as_mut().unwrap().select("s-a".into());
    assert_eq!(app.agent.as_ref().unwrap().field.text(), "我先补充一点");
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_none());
}

#[test]
fn ade_confirm_manual_typing_and_ime_dismiss_and_preserve_draft() {
    let (mut app, commands) = setup_ade_bot_app(Some("architect"), "s-bot", false);
    push_completed_assistant(&mut app, "s-bot", "t1", "m1", ADE_CONFIRM_QUESTION);
    paint(&mut app);
    assert!(confirm_hit_rects(&app).1.is_some());

    // IME preedit hides popup immediately without erasing anything.
    app.on_ime(Ime::Preedit("xi".into(), Some((0, 2))));
    paint(&mut app);
    assert!(confirm_hit_rects(&app).1.is_none());
    app.on_ime(Ime::Commit("先改接口".into()));
    assert_eq!(app.agent.as_ref().unwrap().field.text(), "先改接口");
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_none());
    assert!(commands.borrow().is_empty());

    // Clearing the draft does not re-open the dismissed prompt for the same message.
    app.edit_field(|f| {
        f.set_text("");
        true
    });
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_none());

    // A new turn with a fresh confirmation question shows the popup again.
    push_completed_assistant(&mut app, "s-bot", "t2", "m2", ADE_CONFIRM_QUESTION);
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_some());

    // Stale click while a draft exists must NOT overwrite draft or send.
    paint(&mut app);
    let stale_accept = confirm_hit_rects(&app).1.expect("accept hit rect");
    app.agent
        .as_mut()
        .unwrap()
        .field
        .set_text("保留这段草稿");
    assert!(app.agent_click(
        stale_accept.x + stale_accept.w * 0.5,
        stale_accept.y + stale_accept.h * 0.5,
    ));
    assert_eq!(app.agent.as_ref().unwrap().field.text(), "保留这段草稿");
    assert!(commands.borrow().is_empty());
}

#[test]
fn ade_confirm_clicks_send_once_through_real_agent_send_path() {
    // Accept flow
    let (mut app, commands) = setup_ade_bot_app(Some("architect"), "s-bot", false);
    push_completed_assistant(&mut app, "s-bot", "t1", "m1", ADE_CONFIRM_QUESTION);
    paint(&mut app);
    let (_, accept_rect) = confirm_hit_rects(&app);
    let accept_rect = accept_rect.expect("accept button rect");

    click_hit(&mut app, |hit| matches!(hit, Hit::AdeConfirmAccept));
    assert_eq!(commands.borrow().len(), 1);
    match &commands.borrow()[0].1 {
        Command::Send { session, text, .. } => {
            assert_eq!(session, "s-bot");
            assert_eq!(text, ADE_CONFIRM_ACCEPT_TEXT);
        }
        other => panic!("expected Command::Send, got {other:?}"),
    }
    assert_eq!(app.agent.as_ref().unwrap().field.text(), "");
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_none());

    // Repeated click on the previous coordinates must not send a second time.
    paint(&mut app);
    assert!(confirm_hit_rects(&app).1.is_none());
    app.agent_click(
        accept_rect.x + accept_rect.w * 0.5,
        accept_rect.y + accept_rect.h * 0.5,
    );
    assert_eq!(commands.borrow().len(), 1);

    // Cancel flow
    let (mut cancel_app, cancel_commands) = setup_ade_bot_app(Some("architect"), "s-bot", false);
    push_completed_assistant(&mut cancel_app, "s-bot", "t1", "m1", ADE_CONFIRM_QUESTION);
    paint(&mut cancel_app);
    assert!(confirm_hit_rects(&cancel_app).0.is_some());

    click_hit(&mut cancel_app, |hit| matches!(hit, Hit::AdeConfirmCancel));
    assert_eq!(cancel_commands.borrow().len(), 1);
    match &cancel_commands.borrow()[0].1 {
        Command::Send { session, text, .. } => {
            assert_eq!(session, "s-bot");
            assert_eq!(text, ADE_CONFIRM_CANCEL_TEXT);
        }
        other => panic!("expected Command::Send, got {other:?}"),
    }
    assert_eq!(cancel_app.agent.as_ref().unwrap().field.text(), "");
    assert!(cancel_app.agent.as_ref().unwrap().active_ade_confirm().is_none());
}

#[test]
fn ade_confirm_yields_to_real_approval_and_elicitation_requests() {
    let (mut app, commands) = setup_ade_bot_app(Some("architect"), "s-bot", false);
    push_completed_assistant(&mut app, "s-bot", "t1", "m1", ADE_CONFIRM_QUESTION);
    paint(&mut app);
    let stale_accept = confirm_hit_rects(&app).1.expect("confirm accept rect");

    // 1. Real approval takes priority and permissions stay untouched.
    app.agent.as_mut().unwrap().event(Event::Approval(Approval {
        id: 77,
        turn: TurnKey {
            session: "s-bot".into(),
            turn: "t1".into(),
        },
        item: "cmd-1".into(),
        kind: ApprovalKind::Command,
        details: "cargo test".into(),
        command: None,
        reviewable: true,
        decisions: vec![ApprovalDecision::Accept, ApprovalDecision::Decline],
    }));
    paint(&mut app);
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_none());
    assert!(confirm_hit_rects(&app).0.is_none());
    assert!(confirm_hit_rects(&app).1.is_none());
    assert_eq!(
        app.agent.as_ref().unwrap().current_permissions(),
        PermissionMode::Ask
    );
    app.agent_click(
        stale_accept.x + stale_accept.w * 0.5,
        stale_accept.y + stale_accept.h * 0.5,
    );
    assert!(commands.borrow().is_empty());

    // 2. Real elicitation request also takes priority.
    app.agent.as_mut().unwrap().approvals.clear();
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::Elicitation(Elicitation {
            id: 88,
            session: "s-bot".into(),
            message: "请输入目标分支".into(),
            fields: vec![ElicitationField {
                name: "branch".into(),
                title: "分支".into(),
                description: String::new(),
                required: true,
                kind: ElicitationFieldKind::Text,
                default_text: None,
                default_values: Vec::new(),
                default_bool: None,
            }],
        }));
    paint(&mut app);
    assert!(app.agent.as_ref().unwrap().active_ade_confirm().is_none());
    assert!(confirm_hit_rects(&app).0.is_none());
    assert!(confirm_hit_rects(&app).1.is_none());
    assert!(commands.borrow().is_empty());
}

#[test]
fn ade_confirm_renders_in_narrow_light_and_dark_layouts_and_exports_png() {
    // Light mode default panel layout + optional offscreen PNG output.
    let (mut light_app, _) = setup_ade_bot_app(Some("architect"), "s-bot", false);
    push_completed_assistant(
        &mut light_app,
        "s-bot",
        "t1",
        "m1",
        "### 实施计划\n1. 在 `panel.rs` 增加确认状态与独立问句判定\n2. 在 `overlays.rs` 绘制非模态确认小浮窗\n3. 点击按钮走原 `agent_send` 路径\n\n确认按以上方案实施吗？",
    );
    paint(&mut light_app);
    let panel = light_app.agent.as_ref().unwrap();
    let body = panel.rects.body;
    let viewport = panel.viewport;
    let (cancel, accept) = confirm_hit_rects(&light_app);
    let cancel = cancel.expect("light cancel rect");
    let accept = accept.expect("light accept rect");
    assert!(cancel.x >= body.x && accept.right() <= body.right());
    assert!(cancel.right() < accept.x);
    assert!(cancel.y >= viewport.bottom(), "confirm popup must not overlap chat");
    assert!(accept.bottom() <= panel.rects.composer.y);

    if std::env::var_os("KRABO_CONFIRM_PNG").is_some() {
        let renderer = light_app.frame.renderer.take().expect("offscreen renderer");
        let snapshot = renderer.snapshot().expect("snapshot image");
        let mut rgba = Vec::with_capacity(snapshot.pixels.len() * 4);
        for &px in &snapshot.pixels {
            rgba.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8, 0xff]);
        }
        let png = winc_editor::paste::encode_png(
            snapshot.width as usize,
            snapshot.height as usize,
            &rgba,
        )
        .expect("encode confirm png");
        std::fs::write("/tmp/krabo-confirm.png", png).expect("write /tmp/krabo-confirm.png");
        light_app.frame.renderer = Some(renderer);
    }

    // Narrow dark mode: buttons stack cleanly without overflowing bounds.
    let (mut dark_app, _) = setup_ade_bot_app(Some("architect"), "s-bot", true);
    dark_app.agent.as_mut().unwrap().width = 280.0;
    dark_app.relayout();
    push_completed_assistant(&mut dark_app, "s-bot", "t1", "m1", ADE_CONFIRM_QUESTION);
    paint(&mut dark_app);
    let panel = dark_app.agent.as_ref().unwrap();
    let body = panel.rects.body;
    let viewport = panel.viewport;
    let (cancel, accept) = confirm_hit_rects(&dark_app);
    let cancel = cancel.expect("narrow dark cancel rect");
    let accept = accept.expect("narrow dark accept rect");
    assert!(cancel.x >= body.x && accept.right() <= body.right());
    assert!(cancel.right() < accept.x);
    assert!(cancel.y >= viewport.bottom(), "narrow popup must not overlap chat");
    assert!(accept.bottom() <= panel.rects.composer.y);
}
