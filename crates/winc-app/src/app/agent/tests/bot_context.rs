//! Bot system/role context first-turn injection and inline `@bot` mention tests.

use std::path::PathBuf;

use winc_agent::{Backend, Command, Event, Item, ItemKind, Session, TurnKey, TurnStatus};

use super::RecordingProvider;
use crate::app::agent::panel::{Connection, Opening, Panel};

type RecordedCommands = std::rc::Rc<std::cell::RefCell<Vec<(u64, Command)>>>;

fn setup_panel(backend: Backend) -> (Panel, RecordedCommands) {
    let (provider, commands, _events) = RecordingProvider::new();
    let mut panel = Panel::new();
    panel.backend = backend;
    panel.connection = Connection::Ready;
    panel.provider = Some(Box::new(provider));
    (panel, commands)
}

#[test]
fn bot_system_prompt_injects_only_on_first_turn_without_mutating_user_text() {
    let (mut panel, commands) = setup_panel(Backend::Codex);
    panel.pending_bot_id = Some("bot-a".into());
    panel.pending_system_prompt = Some("你是小秘书，回答简明扼要。".into());
    panel.opening = Some(Opening {
        request: 1,
        is_new: true,
        send: false,
    });
    panel.ingest_event(
        Event::SessionOpened(
            1,
            Session {
                id: "s-bot".into(),
                cwd: PathBuf::from("/bot"),
                title: String::new(),
                model: None,
                effort: None,
                updated_at: None,
            },
            Vec::new(),
            None,
        ),
        false,
    );
    assert!(panel.pending_system_prompt.is_none());
    assert!(panel.pending_bot_id.is_none());
    assert_eq!(panel.session_tabs()[0].bot_id.as_deref(), Some("bot-a"));

    panel.field.set_text("你好");
    panel.send();
    let borrowed = commands.borrow();
    assert_eq!(borrowed.len(), 1);
    match &borrowed[0].1 {
        Command::Send { text, context, .. } => {
            assert_eq!(text, "你好");
            assert_eq!(
                context.as_deref(),
                Some(
                    "<bot_system_instructions>\n你是小秘书，回答简明扼要。\n</bot_system_instructions>"
                )
            );
        }
        other => panic!("expected Command::Send, got {other:?}"),
    }
    drop(borrowed);

    let turn = TurnKey {
        session: "s-bot".into(),
        turn: "t1".into(),
    };
    let send_id = commands.borrow()[0].0;
    panel.ingest_event(Event::TurnStarted(Some(send_id), turn.clone()), false);
    panel.ingest_event(Event::TurnEnded(turn, TurnStatus::Completed), false);

    panel.field.set_text("第二句");
    panel.send();
    let borrowed = commands.borrow();
    assert_eq!(borrowed.len(), 2);
    match &borrowed[1].1 {
        Command::Send { text, context, .. } => {
            assert_eq!(text, "第二句");
            assert!(context.is_none());
        }
        other => panic!("expected Command::Send, got {other:?}"),
    }
}

#[test]
fn bot_system_prompt_not_injected_on_resumed_session_with_history() {
    let (mut panel, commands) = setup_panel(Backend::Codex);
    panel.pending_system_prompt = Some("不应注入到历史会话".into());
    panel.opening = Some(Opening {
        request: 2,
        is_new: false,
        send: false,
    });
    let old_turn = TurnKey {
        session: "s-old".into(),
        turn: "t0".into(),
    };
    panel.ingest_event(
        Event::SessionOpened(
            2,
            Session {
                id: "s-old".into(),
                cwd: PathBuf::from("/bot"),
                title: "旧会话".into(),
                model: None,
                effort: None,
                updated_at: None,
            },
            vec![winc_agent::Turn {
                key: old_turn,
                status: TurnStatus::Completed,
                items: vec![Item {
                    id: "u0".into(),
                    kind: ItemKind::User,
                    text: "之前的消息".into(),
                    output: String::new(),
                    status: "completed".into(),
                    files: Vec::new(),
                    file_stats: Vec::new(),
                    cwd: None,
                    exit_code: None,
                    duration_ms: None,
                }],
            }],
            None,
        ),
        false,
    );
    panel.field.set_text("继续聊");
    panel.send();
    let borrowed = commands.borrow();
    assert_eq!(borrowed.len(), 1);
    match &borrowed[0].1 {
        Command::Send { text, context, .. } => {
            assert_eq!(text, "继续聊");
            assert!(context.is_none());
        }
        other => panic!("expected Command::Send, got {other:?}"),
    }
}

#[test]
fn inline_at_bot_mention_injects_role_context_and_ignores_emails() {
    let (mut panel, commands) = setup_panel(Backend::Codex);
    panel.bot_mentions = vec![
        crate::shell::ShellBotMention {
            workspace_binding: None,
            id: "bot-review".into(),
            name: "评审".into(),
            description: "代码评审".into(),
            context: "# 评审\n先看边界条件。".into(),
        },
        crate::shell::ShellBotMention {
            workspace_binding: None,
            id: "bot-sec".into(),
            name: "安全".into(),
            description: "安全检查".into(),
            context: "# 安全\n检查密钥泄漏。".into(),
        },
    ];
    panel.opening = Some(Opening {
        request: 3,
        is_new: true,
        send: false,
    });
    panel.ingest_event(
        Event::SessionOpened(
            3,
            Session {
                id: "s-mention".into(),
                cwd: PathBuf::from("/repo"),
                title: String::new(),
                model: None,
                effort: None,
                updated_at: None,
            },
            Vec::new(),
            None,
        ),
        false,
    );

    panel
        .field
        .set_text("请联系 user@评审.com，然后 @评审 和 @安全 看看这段代码");
    panel.send();
    let borrowed = commands.borrow();
    assert_eq!(borrowed.len(), 1);
    match &borrowed[0].1 {
        Command::Send { text, context, .. } => {
            assert!(text.contains("@评审"));
            let ctx = context.as_deref().expect("mentioned bot context");
            assert!(ctx.contains("<mentioned_bots>"));
            assert!(ctx.contains("<bot name=\"评审\">"));
            assert!(ctx.contains("<bot name=\"安全\">"));
            assert!(ctx.contains("先看边界条件。"));
            assert!(ctx.contains("检查密钥泄漏。"));
        }
        other => panic!("expected Command::Send, got {other:?}"),
    }
    drop(borrowed);

    let no_hit = crate::app::agent::panel::format_mentioned_bots_context(
        "mail user@评审.com",
        &panel.bot_mentions,
    );
    assert!(no_hit.is_none());
}
