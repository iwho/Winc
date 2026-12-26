use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use winc_agent::harness::{
    HarnessError, HarnessProvider, LearnResult, RecallMemory, RecallRequest, RecallResult,
    SessionSnapshot,
};

use super::*;
use crate::app::agent::harness::{HarnessRuntime, HarnessSettings};

type RecallReply = Box<dyn Fn(&RecallRequest) -> Result<RecallResult, HarnessError> + Send>;
type LearnReply = Box<dyn Fn(&SessionSnapshot) -> Result<LearnResult, HarnessError> + Send>;
type RecordedCommands = Rc<RefCell<Vec<(u64, Command)>>>;
type RecordedEvents = Rc<RefCell<Vec<Event>>>;

struct MockHarness {
    recall_calls: Mutex<Vec<RecallRequest>>,
    learn_calls: Mutex<Vec<SessionSnapshot>>,
    recall_reply: Mutex<RecallReply>,
    learn_reply: Mutex<LearnReply>,
}

impl MockHarness {
    fn new(
        recall_reply: impl Fn(&RecallRequest) -> Result<RecallResult, HarnessError> + Send + 'static,
        learn_reply: impl Fn(&SessionSnapshot) -> Result<LearnResult, HarnessError> + Send + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            recall_calls: Mutex::new(Vec::new()),
            learn_calls: Mutex::new(Vec::new()),
            recall_reply: Mutex::new(Box::new(recall_reply)),
            learn_reply: Mutex::new(Box::new(learn_reply)),
        })
    }
}

impl HarnessProvider for MockHarness {
    fn recall(&self, request: &RecallRequest) -> Result<RecallResult, HarnessError> {
        self.recall_calls.lock().unwrap().push(request.clone());
        (self.recall_reply.lock().unwrap())(request)
    }

    fn learn(&self, snapshot: &SessionSnapshot) -> Result<LearnResult, HarnessError> {
        self.learn_calls.lock().unwrap().push(snapshot.clone());
        (self.learn_reply.lock().unwrap())(snapshot)
    }
}

fn setup_panel(
    backend: Backend,
    mock: Arc<MockHarness>,
    settings: HarnessSettings,
) -> (
    Panel,
    RecordedCommands,
    RecordedEvents,
    Arc<Mutex<HarnessRuntime>>,
) {
    let (provider, commands, events) = RecordingProvider::new();
    let runtime = HarnessRuntime::with_provider(mock, settings, None);
    let mut panel = Panel::new();
    panel.backend = backend;
    panel.connection = Connection::Ready;
    panel.provider = Some(Box::new(provider));
    panel.set_harness(Arc::clone(&runtime), None);
    let mut conv = Conversation::new(Session {
        id: "sess-1".into(),
        cwd: PathBuf::from("/workspace"),
        title: String::new(),
        model: None,
        effort: None,
        updated_at: None,
    });
    conv.loaded = true;
    panel.conversations.insert("sess-1".into(), conv);
    panel.select("sess-1".into());
    (panel, commands, events, runtime)
}

fn wait_for_recall(panel: &mut Panel, commands: &RecordedCommands) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while commands.borrow().is_empty() && Instant::now() < deadline {
        panel.drain_harness_events();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_for_learn(mock: &Arc<MockHarness>, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while mock.learn_calls.lock().unwrap().len() < expected && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn recall_injects_context_separately_and_deduplicates_across_all_backends() {
    for backend in [Backend::Codex, Backend::Claude, Backend::OpenCode] {
        let mock = MockHarness::new(
            |_| {
                Ok(RecallResult {
                    memories: vec![RecallMemory {
                        id: "mem-1".into(),
                        title: "Keep traits small".into(),
                        score: 0.92,
                        layer: "personal".into(),
                        body: "Prefer minimal traits without async runtime overhead.".into(),
                    }],
                    formatted: "## Relevant\n- Keep traits small".into(),
                    token_estimate: 28,
                    skipped_already_injected: 0,
                    jev_used: true,
                    fallback_reason: None,
                    latency_ms: 12,
                })
            },
            |s| {
                Ok(LearnResult {
                    session_id: s.session_id.clone(),
                    added: 1,
                    ..LearnResult::default()
                })
            },
        );
        let (mut panel, commands, _, runtime) =
            setup_panel(backend, Arc::clone(&mock), HarnessSettings::default());
        panel.field.set_text("Design an adapter trait");
        panel.send();
        wait_for_recall(&mut panel, &commands);
        assert_eq!(commands.borrow().len(), 1);
        match &commands.borrow()[0].1 {
            Command::Send { text, context, .. } => {
                assert_eq!(text, "Design an adapter trait");
                let ctx = context.as_deref().expect("context should be injected");
                assert!(ctx.contains("<personal_harness_context>"));
                assert!(ctx.contains("Keep traits small"));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // Sending a second prompt where the same memory ID is returned must NOT re-inject it.
        panel.conversations.get_mut("sess-1").unwrap().send_request = None;
        panel.field.set_text("Follow up question");
        panel.send();
        let deadline = Instant::now() + Duration::from_secs(2);
        while commands.borrow().len() < 2 && Instant::now() < deadline {
            panel.drain_harness_events();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(commands.borrow().len(), 2);
        match &commands.borrow()[1].1 {
            Command::Send { text, context, .. } => {
                assert_eq!(text, "Follow up question");
                assert!(
                    context.is_none(),
                    "duplicate memory must not be re-injected"
                );
            }
            other => panic!("unexpected command: {other:?}"),
        }
        let guard = runtime.lock().unwrap();
        assert_eq!(guard.stats.recall_count, 2);
        assert_eq!(guard.stats.recall_hits, 1);
        assert_eq!(guard.stats.injected_memories, 1);
    }
}

#[test]
fn recall_empty_timeout_and_unavailable_degrade_without_modifying_prompt() {
    let cases: Vec<(&str, RecallReply)> = vec![
        ("empty", Box::new(|_| Ok(RecallResult::empty(None)))),
        ("timeout", Box::new(|_| Err(HarnessError::Timeout))),
        (
            "unavailable",
            Box::new(|_| Err(HarnessError::Unavailable("missing binary".into()))),
        ),
    ];
    for (name, reply) in cases {
        let mock = Arc::new(MockHarness {
            recall_calls: Mutex::new(Vec::new()),
            learn_calls: Mutex::new(Vec::new()),
            recall_reply: Mutex::new(reply),
            learn_reply: Mutex::new(Box::new(|_| Ok(LearnResult::default()))),
        });
        let (mut panel, commands, _, runtime) =
            setup_panel(Backend::Codex, mock, HarnessSettings::default());
        panel.field.set_text("Fix compiler warning");
        panel.send();
        wait_for_recall(&mut panel, &commands);
        assert_eq!(commands.borrow().len(), 1, "case {name}");
        match &commands.borrow()[0].1 {
            Command::Send { text, context, .. } => {
                assert_eq!(text, "Fix compiler warning", "case {name}");
                assert!(context.is_none(), "case {name}");
            }
            other => panic!("unexpected command for {name}: {other:?}"),
        }
        let guard = runtime.lock().unwrap();
        assert_eq!(guard.stats.recall_count, 1, "case {name}");
        if name == "timeout" {
            assert_eq!(guard.stats.recall_timeouts, 1);
            assert_eq!(guard.stats.recall_failures, 1);
        } else if name == "unavailable" {
            assert_eq!(guard.stats.recall_failures, 1);
        }
    }
}

#[test]
fn disabled_harness_matches_original_winc_behavior() {
    let mock = MockHarness::new(
        |_| panic!("recall must not be called when disabled"),
        |_| panic!("learn must not be called when disabled"),
    );
    let settings = HarnessSettings {
        enabled: false,
        ..HarnessSettings::default()
    };
    let (mut panel, commands, _, runtime) =
        setup_panel(Backend::Codex, Arc::clone(&mock), settings);
    panel.field.set_text("Hello world");
    panel.send();
    assert_eq!(commands.borrow().len(), 1);
    match &commands.borrow()[0].1 {
        Command::Send { text, context, .. } => {
            assert_eq!(text, "Hello world");
            assert!(context.is_none());
        }
        other => panic!("unexpected command: {other:?}"),
    }
    assert!(mock.recall_calls.lock().unwrap().is_empty());
    let snap = SessionSnapshot {
        session_id: "codex:sess-1".into(),
        agent: "codex".into(),
        user_inputs: vec!["Hello".into()],
        user_corrections: Vec::new(),
        final_result: Some("Hi".into()),
        tool_summaries: Vec::new(),
        status: TurnStatus::Completed,
        is_enterprise: false,
    };
    assert!(!HarnessRuntime::submit_learn(&runtime, snap, None));
    assert!(mock.learn_calls.lock().unwrap().is_empty());
}

#[test]
fn auto_learn_deduplicates_retries_and_blocks_sensitive_data() {
    let attempts = Arc::new(Mutex::new(0u32));
    let attempts_clone = Arc::clone(&attempts);
    let mock = MockHarness::new(
        |_| Ok(RecallResult::empty(None)),
        move |s| {
            let mut n = attempts_clone.lock().unwrap();
            *n += 1;
            if *n == 1 {
                Err(HarnessError::Failed("transient".into()))
            } else {
                Ok(LearnResult {
                    session_id: s.session_id.clone(),
                    added: 1,
                    ..LearnResult::default()
                })
            }
        },
    );
    let settings = HarnessSettings {
        learn_async: false,
        ..HarnessSettings::default()
    };
    let runtime = HarnessRuntime::with_provider(
        Arc::clone(&mock) as Arc<dyn HarnessProvider>,
        settings,
        None,
    );

    // 1. Sensitive snapshot must never reach provider.learn().
    let sensitive = SessionSnapshot {
        session_id: "codex:secret".into(),
        agent: "codex".into(),
        user_inputs: vec!["Use sk-proj-abcdefghijklmnopqrstuvwxyz123456".into()],
        user_corrections: Vec::new(),
        final_result: Some("Done".into()),
        tool_summaries: Vec::new(),
        status: TurnStatus::Completed,
        is_enterprise: false,
    };
    assert!(!HarnessRuntime::submit_learn(&runtime, sensitive, None));
    assert!(mock.learn_calls.lock().unwrap().is_empty());
    assert_eq!(runtime.lock().unwrap().stats.learn_blocked_privacy, 1);

    // 2. Normal snapshot fails once, stays queued for retry, then succeeds when retried.
    let snap = SessionSnapshot {
        session_id: "codex:clean-1".into(),
        agent: "codex".into(),
        user_inputs: vec!["Prefer small traits".into()],
        user_corrections: Vec::new(),
        final_result: Some("Applied small trait pattern.".into()),
        tool_summaries: vec!["test: cargo test (completed, exit 0)".into()],
        status: TurnStatus::Completed,
        is_enterprise: false,
    };
    assert!(HarnessRuntime::submit_learn(&runtime, snap.clone(), None));
    wait_for_learn(&mock, 1);
    {
        let guard = runtime.lock().unwrap();
        assert_eq!(guard.stats.learn_failure_count, 1);
        assert_eq!(guard.learn_queue.len(), 1);
    }

    // Duplicate session while queued is rejected.
    assert!(!HarnessRuntime::submit_learn(&runtime, snap.clone(), None));

    // Directly test retry success through the queue.
    let job = runtime
        .lock()
        .unwrap()
        .learn_queue
        .take_ready(u64::MAX)
        .unwrap();
    let res = mock.learn(&job.snapshot).unwrap();
    assert_eq!(res.added, 1);
    {
        let mut guard = runtime.lock().unwrap();
        guard.learn_queue.mark_succeeded(&job.snapshot.session_id);
        guard.stats.learn_success_count += 1;
        guard.stats.learn_queue_len = guard.learn_queue.len();
    }
    assert!(!HarnessRuntime::submit_learn(&runtime, snap, None));
    assert_eq!(runtime.lock().unwrap().stats.learn_success_count, 1);
}

#[test]
fn settings_controls_update_config_and_sync_harness_runtime() {
    let mut app = blank_app(false);
    let all = Setting::all(&winc_layout::Listed::default(), app.settings_modules());
    for s in [
        Setting::HarnessEnabled,
        Setting::HarnessGeneralEnabled,
        Setting::HarnessPersonalEnabled,
        Setting::HarnessRecallEnabled,
        Setting::HarnessLearnEnabled,
        Setting::HarnessMaxMemories,
        Setting::HarnessMaxTokens,
        Setting::HarnessExecutable,
        Setting::HarnessDir,
    ] {
        assert!(all.contains(&s));
        assert_eq!(s.page(), SettingsPage::Modules);
    }
    app.settings_toggle(Setting::HarnessEnabled);
    assert!(!app.config.harness_enabled());
    assert!(!app.harness.lock().unwrap().settings.enabled);

    app.settings_toggle(Setting::HarnessEnabled);
    assert!(app.config.harness_enabled());
    assert!(app.harness.lock().unwrap().settings.enabled);

    app.settings.selected = Setting::HarnessMaxMemories;
    app.settings_step(true);
    assert_eq!(app.config.harness_max_memories(), 6);
    assert_eq!(app.harness.lock().unwrap().settings.max_memories, 6);

    app.settings.selected = Setting::HarnessMaxTokens;
    app.settings_step(true);
    assert_eq!(app.config.harness_max_tokens(), 550);
    assert_eq!(app.harness.lock().unwrap().settings.max_tokens, 550);
}

#[test]
fn injected_memories_render_on_user_card_and_toggle_expand() {
    let (mut app, turn) = test_panel(0);
    let mock = MockHarness::new(
        |_| {
            Ok(RecallResult {
                memories: vec![RecallMemory {
                    id: "mem-ui-1".into(),
                    title: "Prefer small traits".into(),
                    score: 0.91,
                    layer: "personal".into(),
                    body: "Keep provider adapters minimal and synchronous.".into(),
                }],
                formatted: "## Relevant\n- Prefer small traits".into(),
                token_estimate: 24,
                skipped_already_injected: 0,
                jev_used: true,
                fallback_reason: None,
                latency_ms: 8,
            })
        },
        |_| Ok(LearnResult::default()),
    );
    let runtime = HarnessRuntime::with_provider(
        Arc::clone(&mock) as Arc<dyn HarnessProvider>,
        HarnessSettings::default(),
        None,
    );
    let (provider, commands, _) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.provider = Some(Box::new(provider));
    panel.set_harness(runtime, None);
    panel.field.set_text("Design a trait");
    panel.send();
    wait_for_recall(panel, &commands);

    // Simulate provider echoing back the original user item for the new turn.
    panel.ingest_event(
        Event::Item(
            turn.clone(),
            Item {
                id: "u-mem".into(),
                kind: ItemKind::User,
                text: "Design a trait".into(),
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
        false,
    );

    let card = &panel.current().unwrap().transcript.cards[0];
    assert_eq!(card.item.text, "Design a trait");
    assert_eq!(card.memories.len(), 1);
    assert!(!card.memories_expanded);

    paint(&mut app);
    let collapsed_h = app
        .agent
        .as_ref()
        .unwrap()
        .current()
        .unwrap()
        .transcript
        .cards[0]
        .height;
    let expected_ordinal = app
        .agent
        .as_ref()
        .unwrap()
        .current()
        .unwrap()
        .transcript
        .first;
    assert!(
        app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::ToggleMemory(i) if *i == expected_ordinal))
    );

    click_hit(
        &mut app,
        |hit| matches!(hit, Hit::ToggleMemory(i) if *i == expected_ordinal),
    );
    paint(&mut app);
    let card = &app
        .agent
        .as_ref()
        .unwrap()
        .current()
        .unwrap()
        .transcript
        .cards[0];
    assert!(card.memories_expanded);
    assert!(card.height > collapsed_h);
}

#[test]
fn bot_system_prompt_injects_only_on_first_turn_without_mutating_user_text() {
    let mock = MockHarness::new(
        |_| Err(HarnessError::Unavailable("disabled".into())),
        |_| Err(HarnessError::Unavailable("disabled".into())),
    );
    let (mut panel, commands, _events, _rt) = setup_panel(
        Backend::Codex,
        mock,
        HarnessSettings {
            recall_enabled: false,
            learn_enabled: false,
            ..HarnessSettings::default()
        },
    );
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

    panel.field.set_text("你好");
    panel.send();
    let borrowed = commands.borrow();
    assert_eq!(borrowed.len(), 1);
    match &borrowed[0].1 {
        Command::Send { text, context, .. } => {
            assert_eq!(text, "你好");
            assert_eq!(
                context.as_deref(),
                Some("<bot_system_instructions>\n你是小秘书，回答简明扼要。\n</bot_system_instructions>")
            );
        }
        other => panic!("expected Command::Send, got {other:?}"),
    }
    drop(borrowed);

    // 结束首轮后发送第二轮，不再重复注入 system_prompt。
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
fn bot_system_prompt_merges_with_recalled_memory_context() {
    let leading = crate::app::agent::panel::format_bot_system_prompt("你是代码评审助手");
    let extra = winc_agent::harness::format_memory_context("## Relevant\n- Keep diffs small.");
    let merged = crate::app::agent::panel::merge_prompt_context(leading.clone(), extra.clone())
        .expect("merged context");
    assert!(merged.starts_with(leading.as_deref().unwrap()));
    assert!(merged.ends_with(extra.as_deref().unwrap()));
}

#[test]
fn bot_system_prompt_not_injected_on_resumed_session_with_history() {
    let mock = MockHarness::new(
        |_| Err(HarnessError::Unavailable("disabled".into())),
        |_| Err(HarnessError::Unavailable("disabled".into())),
    );
    let (mut panel, commands, _events, _rt) = setup_panel(
        Backend::Codex,
        mock,
        HarnessSettings {
            recall_enabled: false,
            learn_enabled: false,
            ..HarnessSettings::default()
        },
    );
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
fn bot_memory_scope_isolates_recall_dedup_and_toggle_disables_recall() {
    let k_default = crate::app::agent::harness::harness_session_key_scoped(Backend::Codex, None, "s1");
    let k_bot1 =
        crate::app::agent::harness::harness_session_key_scoped(Backend::Codex, Some("bot:bot-1"), "s1");
    let k_bot2 =
        crate::app::agent::harness::harness_session_key_scoped(Backend::Codex, Some("bot:bot-2"), "s1");
    assert_eq!(k_default, "codex:s1");
    assert_eq!(k_bot1, "codex:bot:bot-1:s1");
    assert_eq!(k_bot2, "codex:bot:bot-2:s1");
    assert_ne!(k_bot1, k_bot2);

    // 关闭 memory_enabled 后，即使全局 Harness 已开启召回，也必须直接跳过召回发送。
    let mock = MockHarness::new(
        |_| {
            Ok(RecallResult {
                memories: vec![RecallMemory {
                    id: "m1".into(),
                    title: "Remember".into(),
                    score: 0.9,
                    layer: "personal".into(),
                    body: "Keep code concise.".into(),
                }],
                formatted: "## Relevant\n- Keep code concise.".into(),
                token_estimate: 16,
                skipped_already_injected: 0,
                jev_used: true,
                fallback_reason: None,
                latency_ms: 4,
            })
        },
        |_| Err(HarnessError::Unavailable("disabled".into())),
    );
    let (mut panel, commands, _events, _rt) = setup_panel(
        Backend::Codex,
        Arc::clone(&mock),
        HarnessSettings {
            enabled: true,
            recall_enabled: true,
            learn_enabled: false,
            ..HarnessSettings::default()
        },
    );
    panel.memory_scope = Some("bot:bot-1".into());
    panel.memory_enabled = false;
    panel.field.set_text("hello bot");
    panel.send();
    assert!(mock.recall_calls.lock().unwrap().is_empty());
    assert_eq!(commands.borrow().len(), 1);
    assert!(matches!(&commands.borrow()[0].1, Command::Send { context: None, .. }));

    let send1_id = commands.borrow()[0].0;
    let t1 = TurnKey {
        session: "sess-1".into(),
        turn: "t1".into(),
    };
    panel.ingest_event(Event::TurnStarted(Some(send1_id), t1.clone()), false);
    panel.ingest_event(Event::TurnEnded(t1, TurnStatus::Completed), false);

    // 开启 memory_enabled 后，召回请求带上 bot 专属 session_id。
    panel.memory_enabled = true;
    panel.field.set_text("hello again");
    panel.send();
    let deadline = Instant::now() + Duration::from_secs(2);
    while commands.borrow().len() < 2 && Instant::now() < deadline {
        panel.drain_harness_events();
        std::thread::sleep(Duration::from_millis(5));
    }
    let calls = mock.recall_calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].session_id.as_deref(), Some("codex:bot:bot-1:sess-1"));
}
