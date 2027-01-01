//! Agent panel state, event, worktree, and rendering tests.

use super::*;
use crate::app::snapshot::{blank_app, paint};

fn test_panel(size: usize) -> (App, TurnKey) {
    let mut app = blank_app(false);
    app.toggle_agent();
    let panel = app.agent.as_mut().unwrap();
    panel.opening = Some(Opening {
        request: 1,
        send: false,
        is_new: true,
    });
    let key = TurnKey {
        session: "sample".into(),
        turn: "turn".into(),
    };
    panel.event(Event::SessionOpened(
        1,
        Session {
            id: key.session.clone(),
            cwd: PathBuf::new(),
            title: "Winc · Agent transcript".into(),
            model: None,
            effort: None,
            updated_at: None,
        },
        Vec::new(),
        None,
    ));
    panel.connection = Connection::Ready;
    panel.error = None;
    for index in 0..size {
        panel.event(Event::Delta(
            key.clone(),
            index.to_string(),
            DeltaKind::Message,
            format!("消息 {index} · reply with `code`."),
        ));
    }
    (app, key)
}

fn test_temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("winc-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn app_in_dir(path: &Path) -> App {
    let mut app = blank_app(false);
    app.editor.open_folder(path).unwrap();
    app.relayout();
    app
}

fn click_hit(app: &mut App, predicate: impl Fn(&Hit) -> bool) {
    paint(app);
    let rect = app
        .agent
        .as_ref()
        .unwrap()
        .hits
        .iter()
        .find_map(|(rect, hit)| predicate(hit).then_some(*rect))
        .expect("expected matching Hit rect");
    assert!(app.agent_click(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5));
}

mod actions;
mod ade_confirm;
mod bot_context;
mod models;
mod provider;
mod transcript;
mod worktrees;

pub(super) use provider::RICH;
pub(super) use worktrees::RecordingProvider;

#[test]
fn diff_questions_keep_editor_focus_and_run_in_an_independent_fifo() {
    use crate::app::input::context_menu::{MenuCommand, MenuEntry, MenuTarget};
    use winc_editor::diff_view::{DiffSide, DiffView, ReadSelection};

    let dir = test_temp_dir("diff-follow-up");
    let root = winc_config::files::canonicalize(&dir).unwrap();
    let path = root.join("tracked.rs");
    let old = "one\nold value\n";
    let new = "one\nnew value\n";
    let mut app = app_in_dir(&root);
    let language = winc_syntax::detect("tracked.rs");
    let mut diff = DiffView::new(
        DiffSide::new("before", old, None, language),
        DiffSide::new("after", new, Some(path), language),
    );
    let (provider, commands, events) = RecordingProvider::new();
    let mut panel = Panel::new();
    panel.shown = false;
    panel.root = Some(root.clone());
    panel.workspace_root = Some(root.clone());
    panel.connection = Connection::Ready;
    panel.provider = Some(Box::new(provider));
    let session = |id: &str| Session {
        id: id.into(),
        cwd: root.clone(),
        title: String::new(),
        model: None,
        effort: None,
        updated_at: None,
    };
    let mut main = Conversation::new(session("main"));
    main.loaded = true;
    main.running = Some(TurnKey {
        session: "main".into(),
        turn: "main-turn".into(),
    });
    panel.conversations.insert("main".into(), main);
    panel.select("main".into());
    panel.field.set_text("Keep this draft");
    app.agent = Some(Box::new(panel));

    diff.read_selection = Some(ReadSelection {
        side: 0,
        range: (4, 13),
    });
    app.editor.show_diff_in(None, "tracked.rs", diff, None);
    let doc = app.editor.active().unwrap().id;
    for question in ["Why this change?", "What calls it?"] {
        app.open_context_menu(MenuTarget::Diff(doc, false), (240.0, 120.0));
        assert!(
            app.overlays
                .context_menu
                .as_ref()
                .unwrap()
                .entries
                .iter()
                .any(|entry| { matches!(entry, MenuEntry::Item(MenuCommand::AskAgent, true)) })
        );
        app.run_menu_command(MenuCommand::AskAgent);
        assert_eq!(app.focus, Focus::Prompt);
        paint(&mut app);
        app.bars.goto_input.as_mut().unwrap().set_text(question);
        app.submit_prompt();
        assert_eq!(app.focus, Focus::Editor);
        assert_eq!(app.editor.active().unwrap().id, doc);
        assert!(!app.agent.as_ref().unwrap().shown);
    }
    assert!(matches!(
        commands.borrow().as_slice(),
        [(1, Command::NewReadOnlySession)]
    ));
    events.borrow_mut().push(Event::SessionOpened(
        1,
        session("questions"),
        Vec::new(),
        None,
    ));
    app.poll_agent();
    assert!(
        matches!(&commands.borrow()[1], (2, Command::Send { session, text, .. })
        if session == "questions" && text.starts_with("Why this change?")
            && text.contains("tracked.rs:2") && text.contains("old value"))
    );
    assert_eq!(commands.borrow().len(), 2);
    let key = TurnKey {
        session: "questions".into(),
        turn: "first".into(),
    };
    events.borrow_mut().extend([
        Event::TurnStarted(Some(2), key.clone()),
        Event::Item(
            key.clone(),
            Item {
                id: "question".into(),
                kind: ItemKind::User,
                text: "Why this change?\n\nSelected diff text (before), tracked.rs:2:\nold value"
                    .into(),
                output: String::new(),
                status: String::new(),
                files: Vec::new(),
                file_stats: Vec::new(),
                cwd: None,
                exit_code: None,
                duration_ms: None,
            },
            true,
        ),
        Event::Delta(
            key.clone(),
            "reply".into(),
            DeltaKind::Message,
            "Answer one".into(),
        ),
    ]);
    app.poll_agent();
    assert_eq!(commands.borrow().len(), 2);
    events
        .borrow_mut()
        .push(Event::TurnEnded(key, TurnStatus::Completed));
    app.poll_agent();
    assert!(
        matches!(&commands.borrow()[2], (3, Command::Send { text, .. })
        if text.starts_with("What calls it?"))
    );

    let panel = app.agent.as_ref().unwrap();
    assert_eq!(panel.selected.as_deref(), Some("main"));
    assert!(panel.current().unwrap().running.is_some());
    assert_eq!(panel.field.text(), "Keep this draft");
    app.toggle_agent();
    click_hit(&mut app, |hit| matches!(hit, Hit::FollowUp));
    let panel = app.agent.as_ref().unwrap();
    assert!(panel.in_follow_up());
    assert!(
        panel
            .current()
            .unwrap()
            .transcript
            .cards
            .iter()
            .any(|card| card.item.text == "Answer one")
    );
    app.new_file();
    assert_ne!(app.editor.active().unwrap().id, doc);
    click_hit(&mut app, |hit| matches!(hit, Hit::ReturnToFollowUpDiff));
    assert_eq!(app.editor.active().unwrap().id, doc);
    assert_eq!(app.focus, Focus::Editor);
    click_hit(&mut app, |hit| matches!(hit, Hit::DraftFromFollowUp(_)));
    let panel = app.agent.as_ref().unwrap();
    assert_eq!(panel.selected.as_deref(), Some("main"));
    assert_eq!(panel.field.text(), "Keep this draft");
    assert_eq!(app.focus, Focus::Agent);
    assert_eq!(commands.borrow().len(), 3);
    assert_eq!(panel.attachments.len(), 1);
    let mut context = String::new();
    panel.attachments[0].append_to(&mut context);
    for included in ["Why this change?", "old value", "Answer one"] {
        assert!(context.contains(included));
    }
    assert!(!context.contains("What calls it?"));
    click_hit(&mut app, |hit| matches!(hit, Hit::Detach(0)));
    let panel = app.agent.as_mut().unwrap();
    assert!(panel.attachments.is_empty());
    panel.field.set_text("");
    click_hit(&mut app, |hit| matches!(hit, Hit::FollowUp));
    click_hit(&mut app, |hit| matches!(hit, Hit::DraftFromFollowUp(_)));
    let panel = app.agent.as_ref().unwrap();
    assert_eq!(panel.field.text(), t!("agent-follow-up-draft-text"));
    assert_eq!(commands.borrow().len(), 3);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pet_anchors_to_composer_and_keeps_its_drag_position_when_reopened() {
    let (mut app, turn) = test_panel(0);
    app.agent.as_mut().unwrap().field.set_text("draft");
    paint(&mut app);
    let bounds = app.agent_rects().body;
    let send_button = |app: &App| {
        app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .find_map(|(rect, hit)| matches!(hit, Hit::Send).then_some(*rect))
            .unwrap()
    };
    let send = send_button(&app);
    let pet = app.agent_pet.rect;
    assert_eq!(pet.w, 56.0);
    assert!((pet.right() - send.right()).abs() <= 0.5);
    assert!((pet.bottom() - send.y).abs() <= 0.5);
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnStarted(None, turn));
    paint(&mut app);
    assert_eq!(send_button(&app), send);
    assert_eq!(app.agent_pet.rect, pet);

    let grab = (10.0, 12.0);
    app.on_mouse_move(pet.x + grab.0, pet.y + grab.1);
    app.on_mouse_down(winit::event::MouseButton::Left);
    let Drag::AgentPet(actual_grab) = app.pointer.drag else {
        panic!("press did not start the pet drag");
    };
    assert_eq!(actual_grab, grab);
    app.on_mouse_move(pet.x + grab.0 - 10.0, pet.y + grab.1);
    app.on_mouse_up(winit::event::MouseButton::Left);
    assert_eq!(app.agent_pet.rect.x, pet.x - 10.0);

    app.on_mouse_down(winit::event::MouseButton::Left);
    app.on_mouse_move(bounds.right() + 100.0, bounds.y - 100.0);
    app.on_mouse_up(winit::event::MouseButton::Left);
    paint(&mut app);
    let parked = app.agent_pet.rect;
    assert_eq!(parked.right(), bounds.right());
    assert_eq!(parked.y, bounds.y);

    app.toggle_agent();
    assert_eq!(app.agent_pet.rect.w, 0.0);
    assert!(matches!(app.pointer.drag, Drag::None));
    app.toggle_agent();
    paint(&mut app);
    assert_eq!(app.agent_pet.rect, parked);
    app.drag_agent_pet(pet.x + grab.0 - 4.0, pet.y + grab.1, grab);
    app.release_agent_pet();
    assert_eq!(app.agent_pet.rect, pet);

    let field_width = app.agent.as_ref().unwrap().field.view.area.w;
    app.config.agent_show_pet = Some(false);
    assert_eq!(app.agent_pet_timer(Instant::now()), None);
    paint(&mut app);
    assert_eq!(app.agent_pet.rect.w, 0.0);
    assert!(app.agent.as_ref().unwrap().field.view.area.w > field_width);
    app.config.agent_show_pet = Some(true);
    paint(&mut app);
    assert_eq!(app.agent_pet.rect, pet);
}

#[test]
fn double_clicking_the_pet_opens_and_closes_the_plan_side_chat() {
    use winit::event::MouseButton;

    let (mut app, _) = test_panel(0);
    paint(&mut app);
    let click_pet = |app: &mut App| {
        let pet = app.agent_pet.rect;
        assert!(pet.w > 0.0);
        app.on_mouse_move(pet.x + pet.w / 2.0, pet.y + pet.h / 2.0);
        app.on_mouse_down(MouseButton::Left);
        app.on_mouse_up(MouseButton::Left);
    };

    click_pet(&mut app);
    assert!(!app.agent_split.open);
    click_pet(&mut app);
    assert!(app.agent_split.open);
    assert!(app.agent_split.peer.as_ref().unwrap().plan_only);

    paint(&mut app);
    click_pet(&mut app);
    click_pet(&mut app);
    assert!(app.agent_split.open);

    let (_, _, right) = app.agent_split_rects().unwrap();
    app.focus_agent_pane_at(right.x + right.w / 2.0, right.y + right.h / 2.0);
    assert!(app.agent_split.focus_right);
    app.agent.as_mut().unwrap().field.set_text("side draft");
    paint(&mut app);
    click_pet(&mut app);
    assert!(app.agent_split.open);
    click_pet(&mut app);
    assert!(!app.agent_split.open);
    assert!(app.agent.as_ref().unwrap().shown);
    assert_eq!(
        app.agent_split.peer.as_ref().unwrap().field.text(),
        "side draft"
    );
}

#[test]
fn dismissing_agent_closes_the_side_chat_before_the_main_panel() {
    let (mut app, _) = test_panel(0);
    app.toggle_agent_split();
    assert!(app.agent_split.open);

    app.dismiss_agent();
    assert!(!app.agent_split.open);
    assert!(app.agent.as_ref().unwrap().shown);

    app.dismiss_agent();
    assert!(!app.agent.as_ref().unwrap().shown);
}

#[test]
fn split_maximizes_agent_and_restores_the_previous_layout() {
    for initially_maximized in [false, true] {
        let (mut app, _) = test_panel(0);
        app.agent.as_mut().unwrap().maximized = initially_maximized;
        app.relayout();
        let original_body = app.agent_rects().body;
        let original_top_bar = app.layout.top_bar;

        app.toggle_agent_split();
        assert_eq!(app.agent_rects().body.w, app.layout.editor.w);
        let (left, _, right) = app.agent_split_rects().unwrap();
        assert_eq!(left.y, app.layout.top_bar.bottom());
        assert_eq!(right.y, left.y);
        app.focus_agent_pane_at(right.x + 1.0, right.y + 1.0);
        assert!(app.agent_split.focus_right);

        app.dismiss_agent();
        assert!(!app.agent_split.open);
        assert_eq!(app.agent_rects().body, original_body);
        assert_eq!(app.layout.top_bar, original_top_bar);
    }
}
