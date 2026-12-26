use super::*;

#[test]
fn backend_failures_use_the_active_agent_name() {
    for backend in [Backend::Codex, Backend::Claude, Backend::Antigravity] {
        for error in [
            Failure::Workspace,
            Failure::Start,
            Failure::Exited,
            Failure::Protocol,
            Failure::Timeout,
            Failure::Rejected(7),
        ] {
            let message = failure(backend, error);
            assert!(
                message.contains(backend.name()),
                "{message:?} should name {}",
                backend.name()
            );
        }
    }

    let (mut app, _) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.backend = Backend::Claude;
    panel.connection = Connection::Ready;
    panel.current_mut().unwrap().status = Some(TurnStatus::Failed);
    assert_eq!(
        panel.status(),
        t!("agent-failed", name = Backend::Claude.name())
    );
}

#[test]
fn completion_notification_resumes_a_task_missing_from_the_panel() {
    let (mut app, _) = test_panel(0);
    let (provider, commands, _) = RecordingProvider::new();
    let workspace = app.agent.as_ref().unwrap().root.clone().unwrap();
    let panel = app.agent.as_mut().unwrap();
    panel.backend = Backend::Claude;
    panel.connection = Connection::Ready;
    panel.provider = Some(Box::new(provider));
    panel.conversations.clear();
    panel.selected = None;

    app.focus_agent_notification(&AgentNotification {
        kind: AgentNotificationKind::Completed,
        body: "Finished".into(),
        workspace,
        session: "finished".into(),
        backend: Backend::Claude,
    });

    assert!(
        commands
            .borrow()
            .iter()
            .any(|(_, command)| matches!(command, Command::Resume(id) if id == "finished"))
    );
    assert!(
        app.agent
            .as_ref()
            .unwrap()
            .opening
            .is_some_and(|opening| !opening.is_new)
    );
}

#[test]
fn reconnect_resume_failure_falls_back_to_a_new_session() {
    let mut app = blank_app(false);
    app.toggle_agent();
    let (provider, commands, _) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.provider = Some(Box::new(provider));
    panel.connection = Connection::Ready;
    panel.root = Some(PathBuf::from("/workspace"));
    panel.workspace_root = Some(PathBuf::from("/workspace"));
    let mut conversation = Conversation::new(Session {
        id: "old".into(),
        cwd: PathBuf::from("/workspace"),
        title: "Old session".into(),
        model: None,
        effort: None,
    });
    conversation.loaded = false;
    conversation.order = 42;
    panel.conversations.insert("old".into(), conversation);
    panel.selected = Some("old".into());

    panel.event(Event::Ready {
        login_required: false,
    });
    let resume_id = commands
        .borrow()
        .iter()
        .find_map(|(id, command)| {
            matches!(command, Command::Resume(session) if session == "old").then_some(*id)
        })
        .expect("Ready should resume the selected session");
    assert_eq!(panel.auto_resume_request, Some(resume_id));

    panel.event(Event::RequestFailed(resume_id, Failure::Rejected(-32600)));

    let opening = panel.opening.expect("fallback should open a new session");
    assert!(opening.is_new);
    assert!(panel.error.is_none());
    assert!(matches!(panel.connection, Connection::Ready));
    assert_eq!(panel.selected, None);
    assert!(
        !panel.conversations.contains_key("old"),
        "dead empty stub should be removed in place when auto-resume fails"
    );
    assert_eq!(panel.pending_session_order, Some(42));
    assert!(
        commands.borrow().iter().any(|(id, command)| {
            *id == opening.request && matches!(command, Command::NewSession)
        })
    );
}

#[test]
fn antigravity_renders_modes_models_tier_and_elicitation_dialog() {
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.backend = Backend::Antigravity;
    panel.event(Event::AccountTier(Some("Google AI Pro".into())));
    panel.event(Event::Tokens(turn.clone(), 0, 0, Some(1_048_576)));
    panel.event(Event::SessionModes(
        turn.session.clone(),
        vec![
            ModeOption {
                id: "default".into(),
                name: "Default".into(),
                description: "Ask before edits".into(),
            },
            ModeOption {
                id: "auto".into(),
                name: "Auto".into(),
                description: "Auto approve safe actions".into(),
            },
        ],
        Some("default".into()),
    ));
    panel.event(Event::SessionModels {
        session: turn.session.clone(),
        models: vec![winc_agent::Model {
            id: "gemini-4-neon".into(),
            name: "Gemini 4 Neon".into(),
            efforts: vec!["low".into(), "high".into()],
            default_effort: Some("high".into()),
            is_default: false,
        }],
        current_model: Some("gemini-4-neon".into()),
        current_effort: Some("high".into()),
    });
    assert!(panel.has_permission_control());
    assert!(panel.has_model_control());
    assert!(panel.token_summary().is_some());

    paint(&mut app);
    let panel = app.agent.as_ref().unwrap();
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::TogglePermissions))
    );
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::Show(Tab::Models)))
    );

    // Open mode popup and pick "auto".
    let perm = panel
        .hits
        .iter()
        .find_map(|(r, h)| matches!(h, Hit::TogglePermissions).then_some(*r))
        .unwrap();
    assert!(app.agent_click(perm.x + perm.w / 2.0, perm.y + perm.h / 2.0));
    paint(&mut app);
    let auto_rect = app
        .agent
        .as_ref()
        .unwrap()
        .hits
        .iter()
        .find_map(|(r, h)| matches!(h, Hit::SetMode(id) if id == "auto").then_some(*r))
        .unwrap();
    assert!(app.agent_click(
        auto_rect.x + auto_rect.w / 2.0,
        auto_rect.y + auto_rect.h / 2.0
    ));
    assert_eq!(
        app.agent
            .as_ref()
            .unwrap()
            .current_mode()
            .map(|m| m.id.as_str()),
        Some("auto")
    );

    // Elicitation selection box renders options and custom input.
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::Elicitation(Elicitation {
            id: 7,
            session: turn.session,
            message: "The agent has a question.".into(),
            fields: vec![
                winc_agent::ElicitationField {
                    name: "q1".into(),
                    title: "Pick a color".into(),
                    description: String::new(),
                    required: true,
                    kind: ElicitationFieldKind::SingleSelect(vec![
                        winc_agent::ElicitationOption {
                            value: "1".into(),
                            label: "Red".into(),
                            description: String::new(),
                        },
                        winc_agent::ElicitationOption {
                            value: "2".into(),
                            label: "Blue".into(),
                            description: String::new(),
                        },
                    ]),
                    default_text: None,
                    default_values: Vec::new(),
                    default_bool: None,
                },
                winc_agent::ElicitationField {
                    name: "q1_other".into(),
                    title: "Other".into(),
                    description: "Custom answer".into(),
                    required: false,
                    kind: ElicitationFieldKind::Text,
                    default_text: None,
                    default_values: Vec::new(),
                    default_bool: None,
                },
            ],
        }));
    paint(&mut app);
    let opt_rect = app
        .agent
        .as_ref()
        .unwrap()
        .hits
        .iter()
        .find_map(|(r, h)| matches!(h, Hit::ElicitSelect(0, v) if v == "2").then_some(*r))
        .unwrap();
    assert!(app.agent_click(opt_rect.x + opt_rect.w / 2.0, opt_rect.y + opt_rect.h / 2.0));
    let draft = app.agent.as_ref().unwrap().elicitation().unwrap();
    assert_eq!(draft.single[0].as_deref(), Some("2"));
    assert!(draft.can_submit());
}

#[test]
fn acp_preferences_save_per_agent_and_restore_on_new_session() {
    use std::cell::RefCell;
    use std::rc::Rc;

    struct RecordingAcp {
        commands: Rc<RefCell<Vec<Command>>>,
        events: Vec<Event>,
    }
    impl AgentProvider for RecordingAcp {
        fn submit(&mut self, command: Command) -> Result<u64, SubmitError> {
            let mut list = self.commands.borrow_mut();
            let id = (list.len() + 2) as u64;
            list.push(command);
            Ok(id)
        }
        fn drain(&mut self) -> Vec<Event> {
            std::mem::take(&mut self.events)
        }
    }

    let click = |app: &mut App, matches_hit: &dyn Fn(&Hit) -> bool| {
        paint(app);
        let rect = app
            .agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .find_map(|(rect, hit)| matches_hit(hit).then_some(*rect))
            .unwrap();
        assert!(app.agent_click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0));
    };

    let modes = || {
        vec![
            ModeOption {
                id: "default".into(),
                name: "Default".into(),
                description: "Ask before edits".into(),
            },
            ModeOption {
                id: "auto".into(),
                name: "Auto".into(),
                description: "Auto approve".into(),
            },
        ]
    };
    let flash_active_models = || {
        vec![
            winc_agent::Model {
                id: "gemini-3-flash".into(),
                name: "Gemini 3 Flash".into(),
                efforts: vec!["low".into(), "medium".into()],
                default_effort: Some("medium".into()),
                is_default: false,
            },
            winc_agent::Model {
                id: "gemini-4-neon".into(),
                name: "Gemini 4 Neon".into(),
                efforts: Vec::new(),
                default_effort: None,
                is_default: false,
            },
        ]
    };
    let neon_active_models = || {
        vec![
            winc_agent::Model {
                id: "gemini-3-flash".into(),
                name: "Gemini 3 Flash".into(),
                efforts: Vec::new(),
                default_effort: None,
                is_default: false,
            },
            winc_agent::Model {
                id: "gemini-4-neon".into(),
                name: "Gemini 4 Neon".into(),
                efforts: vec!["low".into(), "high".into()],
                default_effort: Some("high".into()),
                is_default: false,
            },
        ]
    };

    // 1. User chooses mode, model, and effort on Antigravity.
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.backend = Backend::Antigravity;
    panel.event(Event::SessionModes(
        turn.session.clone(),
        modes(),
        Some("default".into()),
    ));
    panel.event(Event::SessionModels {
        session: turn.session.clone(),
        models: flash_active_models(),
        current_model: Some("gemini-3-flash".into()),
        current_effort: Some("medium".into()),
    });

    click(&mut app, &|h| matches!(h, Hit::TogglePermissions));
    click(&mut app, &|h| matches!(h, Hit::SetMode(id) if id == "auto"));
    click(&mut app, &|h| matches!(h, Hit::Show(Tab::Models)));
    click(
        &mut app,
        &|h| matches!(h, Hit::ChooseModel(id) if id == "gemini-4-neon"),
    );
    app.agent.as_mut().unwrap().event(Event::SessionModels {
        session: turn.session.clone(),
        models: neon_active_models(),
        current_model: Some("gemini-4-neon".into()),
        current_effort: Some("high".into()),
    });
    click(&mut app, &|h| matches!(h, Hit::Show(Tab::Models)));
    click(
        &mut app,
        &|h| matches!(h, Hit::ChooseEffort(effort) if effort == "low"),
    );

    assert_eq!(
        app.state.agent_preferences.get("antigravity"),
        Some(&winc_config::AgentPreferences {
            mode: Some("auto".into()),
            model: Some("gemini-4-neon".into()),
            effort: Some("low".into()),
        })
    );

    // 2. Claude saves its own preferences independently.
    app.choose_agent_backend(Backend::Claude);
    let claude_panel = app.agent.as_mut().unwrap();
    claude_panel.connection = Connection::Ready;
    claude_panel.opening = Some(Opening {
        request: 10,
        send: false,
        is_new: true,
    });
    claude_panel.event(Event::SessionOpened(
        10,
        Session {
            id: "c1".into(),
            cwd: PathBuf::new(),
            title: String::new(),
            model: None,
            effort: None,
        },
        Vec::new(),
        None,
    ));
    claude_panel.event(Event::SessionModes(
        "c1".into(),
        vec![
            ModeOption {
                id: "default".into(),
                name: "Default".into(),
                description: String::new(),
            },
            ModeOption {
                id: "acceptEdits".into(),
                name: "Accept Edits".into(),
                description: String::new(),
            },
        ],
        Some("default".into()),
    ));
    claude_panel.event(Event::SessionModels {
        session: "c1".into(),
        models: vec![
            winc_agent::Model {
                id: "claude-haiku".into(),
                name: "Claude Haiku".into(),
                efforts: Vec::new(),
                default_effort: None,
                is_default: false,
            },
            winc_agent::Model {
                id: "claude-sonnet-4".into(),
                name: "Claude Sonnet 4".into(),
                efforts: Vec::new(),
                default_effort: None,
                is_default: false,
            },
        ],
        current_model: Some("claude-haiku".into()),
        current_effort: None,
    });
    click(&mut app, &|h| matches!(h, Hit::TogglePermissions));
    click(
        &mut app,
        &|h| matches!(h, Hit::SetMode(id) if id == "acceptEdits"),
    );
    click(&mut app, &|h| matches!(h, Hit::Show(Tab::Models)));
    click(
        &mut app,
        &|h| matches!(h, Hit::ChooseModel(id) if id == "claude-sonnet-4"),
    );

    assert_eq!(
        app.state.agent_preferences.get("claude"),
        Some(&winc_config::AgentPreferences {
            mode: Some("acceptEdits".into()),
            model: Some("claude-sonnet-4".into()),
            effort: None,
        })
    );
    assert_eq!(
        app.state
            .agent_preferences
            .get("antigravity")
            .and_then(|p| p.mode.as_deref()),
        Some("auto")
    );

    // 3. Reopen Winc from persisted state.json and create a new Antigravity session.
    let mut reopened = blank_app(false);
    reopened.state = winc_config::State::parse(&app.state.to_json());
    reopened.toggle_agent();
    reopened.choose_agent_backend(Backend::Antigravity);
    let ag_commands = Rc::new(RefCell::new(Vec::new()));
    let panel = reopened.agent.as_mut().unwrap();
    panel.provider = Some(Box::new(RecordingAcp {
        commands: Rc::clone(&ag_commands),
        events: vec![Event::Ready {
            login_required: false,
        }],
    }));
    reopened.poll_agent();
    assert!(matches!(ag_commands.borrow()[0], Command::NewSession));
    ag_commands.borrow_mut().clear();

    let panel = reopened.agent.as_mut().unwrap();
    panel.event(Event::SessionOpened(
        2,
        Session {
            id: "s2".into(),
            cwd: PathBuf::from("/project"),
            title: String::new(),
            model: None,
            effort: None,
        },
        Vec::new(),
        None,
    ));
    panel.event(Event::SessionModes(
        "s2".into(),
        modes(),
        Some("default".into()),
    ));
    panel.event(Event::SessionModels {
        session: "s2".into(),
        models: flash_active_models(),
        current_model: Some("gemini-3-flash".into()),
        current_effort: Some("medium".into()),
    });

    // Mode and model are restored right away; effort waits for SetModel to complete.
    assert!(ag_commands.borrow().iter().any(|cmd| matches!(
        cmd,
        Command::SetMode { session, mode } if session == "s2" && mode == "auto"
    )));
    assert!(ag_commands.borrow().iter().any(|cmd| matches!(
        cmd,
        Command::SetModel { session, model } if session == "s2" && model == "gemini-4-neon"
    )));
    assert!(
        !ag_commands
            .borrow()
            .iter()
            .any(|cmd| matches!(cmd, Command::SetEffort { .. }))
    );

    // An intermediate SetMode response with the old model must not trigger SetEffort early
    // or flicker the selected model away from gemini-4-neon.
    ag_commands.borrow_mut().clear();
    panel.event(Event::SessionModes(
        "s2".into(),
        modes(),
        Some("auto".into()),
    ));
    panel.event(Event::SessionModels {
        session: "s2".into(),
        models: flash_active_models(),
        current_model: Some("gemini-3-flash".into()),
        current_effort: Some("medium".into()),
    });
    assert!(ag_commands.borrow().is_empty());
    assert_eq!(panel.model().map(|m| m.id.as_str()), Some("gemini-4-neon"));

    // Once SetModel finishes and reports gemini-4-neon's efforts, SetEffort("low") is sent.
    panel.event(Event::SessionModels {
        session: "s2".into(),
        models: neon_active_models(),
        current_model: Some("gemini-4-neon".into()),
        current_effort: Some("high".into()),
    });
    assert!(ag_commands.borrow().iter().any(|cmd| matches!(
        cmd,
        Command::SetEffort { session, effort } if session == "s2" && effort == "low"
    )));
    assert_eq!(panel.current_mode().map(|m| m.id.as_str()), Some("auto"));
    assert_eq!(panel.model().map(|m| m.id.as_str()), Some("gemini-4-neon"));
    assert_eq!(panel.effort(), Some("low"));

    // 4. Resuming a historical session preserves its own settings without applying saved defaults.
    ag_commands.borrow_mut().clear();
    panel.choose("past-1".into());
    let resume_req = panel.opening.unwrap().request;
    panel.event(Event::SessionOpened(
        resume_req,
        Session {
            id: "past-1".into(),
            cwd: PathBuf::from("/project"),
            title: "Past".into(),
            model: None,
            effort: None,
        },
        Vec::new(),
        None,
    ));
    ag_commands.borrow_mut().clear();
    panel.event(Event::SessionModes(
        "past-1".into(),
        modes(),
        Some("default".into()),
    ));
    panel.event(Event::SessionModels {
        session: "past-1".into(),
        models: flash_active_models(),
        current_model: Some("gemini-3-flash".into()),
        current_effort: Some("medium".into()),
    });
    assert!(ag_commands.borrow().is_empty());
    assert_eq!(panel.current_mode().map(|m| m.id.as_str()), Some("default"));
    assert_eq!(panel.model().map(|m| m.id.as_str()), Some("gemini-3-flash"));

    // 5. Switching to Claude in the reopened app restores Claude's own saved preferences.
    reopened.choose_agent_backend(Backend::Claude);
    let claude_commands = Rc::new(RefCell::new(Vec::new()));
    let panel = reopened.agent.as_mut().unwrap();
    panel.provider = Some(Box::new(RecordingAcp {
        commands: Rc::clone(&claude_commands),
        events: vec![Event::Ready {
            login_required: false,
        }],
    }));
    reopened.poll_agent();
    let new_req = reopened.agent.as_ref().unwrap().opening.unwrap().request;
    claude_commands.borrow_mut().clear();
    let panel = reopened.agent.as_mut().unwrap();
    panel.event(Event::SessionOpened(
        new_req,
        Session {
            id: "c2".into(),
            cwd: PathBuf::from("/project"),
            title: String::new(),
            model: None,
            effort: None,
        },
        Vec::new(),
        None,
    ));
    panel.event(Event::SessionModes(
        "c2".into(),
        vec![
            ModeOption {
                id: "default".into(),
                name: "Default".into(),
                description: String::new(),
            },
            ModeOption {
                id: "acceptEdits".into(),
                name: "Accept Edits".into(),
                description: String::new(),
            },
        ],
        Some("default".into()),
    ));
    panel.event(Event::SessionModels {
        session: "c2".into(),
        models: vec![
            winc_agent::Model {
                id: "claude-haiku".into(),
                name: "Claude Haiku".into(),
                efforts: Vec::new(),
                default_effort: None,
                is_default: false,
            },
            winc_agent::Model {
                id: "claude-sonnet-4".into(),
                name: "Claude Sonnet 4".into(),
                efforts: Vec::new(),
                default_effort: None,
                is_default: false,
            },
        ],
        current_model: Some("claude-haiku".into()),
        current_effort: None,
    });
    assert!(claude_commands.borrow().iter().any(|cmd| matches!(
        cmd,
        Command::SetMode { session, mode } if session == "c2" && mode == "acceptEdits"
    )));
    assert!(claude_commands.borrow().iter().any(|cmd| matches!(
        cmd,
        Command::SetModel { session, model } if session == "c2" && model == "claude-sonnet-4"
    )));
}

#[test]
fn antigravity_discovers_and_opens_historical_sessions() {
    struct MockAcp {
        commands: Vec<Command>,
        events: Vec<Event>,
    }
    impl AgentProvider for MockAcp {
        fn submit(&mut self, command: Command) -> Result<u64, SubmitError> {
            let id = (self.commands.len() + 2) as u64;
            self.commands.push(command);
            Ok(id)
        }
        fn drain(&mut self) -> Vec<Event> {
            std::mem::take(&mut self.events)
        }
    }

    let mut app = blank_app(false);
    app.toggle_agent();
    let panel = app.agent.as_mut().unwrap();
    panel.backend = Backend::Antigravity;
    panel.provider = Some(Box::new(MockAcp {
        commands: Vec::new(),
        events: vec![Event::Ready {
            login_required: false,
        }],
    }));
    app.poll_agent();

    // Ready triggers NewSession (id=2) and History(None) (id=3) for Antigravity too.
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::SessionOpened(
        2,
        Session {
            id: "fresh".into(),
            cwd: PathBuf::from("/project"),
            title: String::new(),
            model: None,
            effort: None,
        },
        Vec::new(),
        None,
    ));
    panel.event(Event::History(
        3,
        vec![Session {
            id: "past-1".into(),
            cwd: PathBuf::from("/project"),
            title: "Saved Antigravity Chat".into(),
            model: None,
            effort: None,
        }],
        None,
    ));
    assert_eq!(panel.history().len(), 2);
    assert_eq!(panel.history()[1].id, "past-1");

    // Clicking the historical session in the History tab loads and displays its transcript.
    panel.show_tab(Tab::History);
    paint(&mut app);
    let row = app
        .agent
        .as_ref()
        .unwrap()
        .hits
        .iter()
        .find_map(|(r, h)| matches!(h, Hit::ChooseSession(id) if id == "past-1").then_some(*r))
        .unwrap();
    assert!(app.agent_click(row.x + row.w / 2.0, row.y + row.h / 2.0));

    let turn = TurnKey {
        session: "past-1".into(),
        turn: "history-1".into(),
    };
    app.agent.as_mut().unwrap().event(Event::SessionOpened(
        5,
        Session {
            id: "past-1".into(),
            cwd: PathBuf::from("/project"),
            title: String::new(),
            model: None,
            effort: None,
        },
        vec![winc_agent::Turn {
            key: turn,
            status: TurnStatus::Completed,
            items: vec![
                Item {
                    id: "u1".into(),
                    kind: ItemKind::User,
                    text: "Previous prompt".into(),
                    output: String::new(),
                    status: String::new(),
                    files: Vec::new(),
                    file_stats: Vec::new(),
                    cwd: None,
                    exit_code: None,
                    duration_ms: None,
                },
                Item {
                    id: "a1".into(),
                    kind: ItemKind::Message,
                    text: "Previous answer".into(),
                    output: String::new(),
                    status: String::new(),
                    files: Vec::new(),
                    file_stats: Vec::new(),
                    cwd: None,
                    exit_code: None,
                    duration_ms: None,
                },
            ],
        }],
        None,
    ));
    let panel = app.agent.as_mut().unwrap();
    assert_eq!(panel.selected_id(), Some("past-1"));
    assert_eq!(panel.session_title(), Some("Saved Antigravity Chat"));
    assert_eq!(panel.transcript().unwrap().cards.len(), 2);
    paint(&mut app);
    assert!(
        !app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::CopyMessage(_)))
    );
}

#[test]
fn user_message_bubble_has_symmetric_vertical_padding() {
    let (mut app, turn) = test_panel(0);
    app.agent.as_mut().unwrap().event(Event::Item(
        turn,
        Item {
            id: "u1".into(),
            kind: ItemKind::User,
            text: "Hello".into(),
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
    paint(&mut app);
    let card = app
        .agent
        .as_mut()
        .unwrap()
        .transcript()
        .unwrap()
        .cards
        .front()
        .unwrap();
    // 1 line (20) + top/bottom pad (2*8=16) + footer (16 + 2*4=24) + card gap (8) = 68.
    assert_eq!(card.height, 68.0);
}

#[test]
fn backend_picker_preserves_drafts_and_rejects_switching_during_a_turn() {
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.field.set_text("codex draft");
    panel.show_tab(Tab::Backends);
    paint(&mut app);
    let panel = app.agent.as_mut().unwrap();
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::ChooseBackend(Backend::Claude)))
    );
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::ChooseBackend(Backend::Antigravity)))
    );
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::ChooseBackend(Backend::OpenCode)))
    );
    panel.event(Event::TurnStarted(None, turn.clone()));
    app.choose_agent_backend(Backend::Claude);
    let panel = app.agent.as_mut().unwrap();
    assert_eq!(panel.backend, Backend::Codex);
    panel.event(Event::TurnEnded(turn, TurnStatus::Completed));

    app.choose_agent_backend(Backend::Claude);
    let panel = app.agent.as_mut().unwrap();
    assert_eq!(panel.backend, Backend::Claude);
    assert_eq!(panel.field.text(), "");
    panel.field.set_text("claude draft");
    app.choose_agent_backend(Backend::Codex);
    assert_eq!(app.agent.as_ref().unwrap().field.text(), "codex draft");
    app.choose_agent_backend(Backend::Claude);
    assert_eq!(app.agent.as_ref().unwrap().field.text(), "claude draft");
    app.choose_agent_backend(Backend::Antigravity);
    let panel = app.agent.as_mut().unwrap();
    assert_eq!(panel.backend, Backend::Antigravity);
    assert!(!panel.supports_steer());
    panel.field.set_text("antigravity draft");
    app.choose_agent_backend(Backend::Codex);
    assert_eq!(app.agent.as_ref().unwrap().field.text(), "codex draft");
    app.choose_agent_backend(Backend::Antigravity);
    assert_eq!(
        app.agent.as_ref().unwrap().field.text(),
        "antigravity draft"
    );
}

#[test]
fn backend_picker_switches_while_a_session_initializes() {
    let (mut app, _) = test_panel(0);

    let panel = app.agent.as_mut().unwrap();
    panel.show_tab(Tab::Backends);
    panel.opening = Some(Opening {
        request: 42,
        send: false,
        is_new: true,
    });
    assert!(!panel.backend_switch_blocked());

    paint(&mut app);
    assert!(
        app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::ChooseBackend(Backend::Antigravity)))
    );

    app.choose_agent_backend(Backend::Antigravity);
    let panel = app.agent.as_ref().unwrap();
    assert_eq!(panel.backend, Backend::Antigravity);
    assert_eq!(
        panel
            .parked_backends
            .get(&Backend::Codex)
            .and_then(|parked| parked.opening)
            .map(|opening| opening.request),
        Some(42)
    );

    app.choose_agent_backend(Backend::Codex);
    let panel = app.agent.as_ref().unwrap();
    assert_eq!(panel.backend, Backend::Codex);
    assert_eq!(panel.opening.map(|opening| opening.request), Some(42));
}

#[test]
fn queued_acknowledgement_preserves_the_current_draft() {
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.field.set_text("same text");
    panel.current_mut().unwrap().send_request = Some(Submission {
        queued: true,
        id: 999,
        steer: false,
        text: "same text".into(),
        attachments: Vec::new(),
        images: Vec::new(),
    });
    panel.acknowledge_submission(&turn.session, 999, false);
    assert_eq!(panel.field.text(), "same text");
    assert!(panel.current().unwrap().send_request.is_none());
}

#[test]
fn composer_permission_menu_selects_a_mode() {
    let (mut app, _) = test_panel(0);
    let click = |app: &mut App, matches_hit: fn(&Hit) -> bool| {
        paint(app);
        let rect = app
            .agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .find_map(|(rect, hit)| matches_hit(hit).then_some(*rect))
            .unwrap();
        assert!(app.agent_click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0));
    };
    click(&mut app, |hit| matches!(hit, Hit::TogglePermissions));
    click(&mut app, |hit| {
        matches!(hit, Hit::SetPermissions(PermissionMode::AutoReview))
    });
    let panel = app.agent.as_ref().unwrap();
    assert_eq!(panel.permissions, PermissionMode::AutoReview);
    assert!(!panel.permissions_open);
    let mut reopened = blank_app(false);
    reopened.state = winc_config::State::parse(&app.state.to_json());
    reopened.toggle_agent();
    assert_eq!(
        reopened.agent.as_ref().unwrap().permissions,
        PermissionMode::AutoReview
    );
}

#[test]
fn permission_menu_options_keep_the_arrow_cursor() {
    let (mut app, _) = test_panel(0);
    app.agent.as_mut().unwrap().permissions = PermissionMode::FullAccess;
    click_hit(&mut app, |hit| matches!(hit, Hit::TogglePermissions));
    paint(&mut app);
    let options = app
        .agent
        .as_ref()
        .unwrap()
        .hits
        .iter()
        .filter_map(|(rect, hit)| {
            if let Hit::SetPermissions(mode) = hit {
                Some((*rect, *mode))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(options.len(), 3);

    for (rect, mode) in options {
        app.pointer.cursor_inside = true;
        app.pointer.mouse = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        app.update_cursor_icon();
        assert_eq!(
            app.pointer.cursor_icon,
            winit::window::CursorIcon::Default,
            "{mode:?}"
        );
    }
}

#[test]
fn pasted_image_appears_in_the_composer_and_can_be_removed() {
    let (mut app, _) = test_panel(0);
    app.focus = Focus::Agent;
    app.clipboard.copied_image = winc_editor::paste::encode_png(1, 1, &[255, 0, 0, 255]);
    app.paste();
    paint(&mut app);
    let panel = app.agent.as_ref().unwrap();
    assert_eq!(panel.images.len(), 1);
    let remove = panel
        .hits
        .iter()
        .find_map(|(rect, hit)| matches!(hit, Hit::RemoveImage(0)).then_some(*rect))
        .unwrap();
    assert!(app.agent_click(remove.x + remove.w / 2.0, remove.y + remove.h / 2.0));
    assert!(app.agent.as_ref().unwrap().images.is_empty());
}

#[test]
fn renders_streamed_code_and_exposes_approval_actions() {
    let mut app = blank_app(false);
    app.toggle_agent();
    let panel = app.agent.as_mut().unwrap();
    panel.opening = Some(Opening {
        request: 4,
        send: false,
        is_new: true,
    });
    panel.event(Event::SessionOpened(
        4,
        Session {
            id: "chat".into(),
            cwd: PathBuf::new(),
            title: "Sample".into(),
            model: None,
            effort: None,
        },
        Vec::new(),
        None,
    ));
    let turn = TurnKey {
        session: "chat".into(),
        turn: "turn".into(),
    };
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.event(Event::Delta(
        turn.clone(),
        "m".into(),
        DeltaKind::Message,
        concat!(
            "### Heading\n\n",
            "\u{60}\u{60}\u{60}rust\nfn main() {}\n\u{60}\u{60}\u{60}"
        )
        .into(),
    ));
    paint(&mut app);
    let panel = app.agent.as_ref().unwrap();
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::CopyMessage(_)))
    );
    app.pointer.cursor_inside = true;
    app.pointer.mouse = (panel.viewport.x + 10.0, panel.viewport.y + 10.0);
    paint(&mut app);
    let panel = app.agent.as_mut().unwrap();
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::CopyMessage(MAX_CARDS)))
    );
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::CopyCode(_)))
    );
    panel.event(Event::Approval(Approval {
        id: 55,
        turn: turn.clone(),
        item: "command".into(),
        kind: winc_agent::ApprovalKind::Command,
        details: "echo hello".into(),
        command: None,
        reviewable: true,
        decisions: vec![ApprovalDecision::Accept, ApprovalDecision::Decline],
    }));
    paint(&mut app);
    let panel = app.agent.as_ref().unwrap();
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::Decide(55, ApprovalDecision::Accept)))
    );
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::Decide(55, ApprovalDecision::Decline)))
    );
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::ApprovalResolved(55));
    panel.event(Event::Delta(
        turn,
        "long".into(),
        DeltaKind::Message,
        "- A line to scroll\n".repeat(300),
    ));
    paint(&mut app);
    let panel = app.agent.as_ref().unwrap();
    let area = panel.viewport;
    assert!(app.scroll_agent(area.x + 5.0, area.y + 5.0, 0.0, -120.0));
    assert!(
        app.agent
            .as_mut()
            .unwrap()
            .transcript()
            .unwrap()
            .anchor
            .is_some()
    );
}
pub(crate) const RICH: &str = "# 项目概览\n\n中英文 **mixed** with `inline code` and [src/main.rs:12](src/main.rs#L12).\n\n> 原生 Markdown 排版\n\n1. 读取文件\n2. Review changes\n\n| Category | Verification | Notes |\n| --- | --- | --- |\n| Markdown | 通过 | Progress and references |\n| Tool output | In progress | Folded by default |\n\n```rust\nfn main() { println!(\"你好\"); }\n```";

#[test]
fn mixed_chinese_markdown_keeps_short_code_and_closing_punctuation_together() {
    let (mut app, turn) = test_panel(0);
    let source = "在 TUI 里切换 Build/Plan，本质是**给当前会话换一个 agent**，从而换一套 system prompt 和权限规则。没选 agent 时回退到`build`（源码和文档都明确：`default_agent` 不合法时用`build`）。子 agent 用的是**自己的权限**，不是父 agent 权限的子集。";
    app.agent.as_mut().unwrap().event(Event::Delta(
        turn,
        "mixed-markdown".into(),
        DeltaKind::Message,
        source.into(),
    ));
    for width in [280.0, 400.0, 600.0] {
        app.agent.as_mut().unwrap().width = width;
        if std::env::var_os("WINC_SNAPSHOT_DIR").is_some() {
            crate::app::snapshot::shoot(&mut app, &format!("agent-mixed-markdown-{width}"));
        } else {
            paint(&mut app);
        }
        let panel = app.agent.as_ref().unwrap();
        let layout = panel.current().unwrap().transcript.cards[0]
            .layout
            .as_ref()
            .unwrap();
        let spans: Vec<_> = panel
            .text_hits
            .iter()
            .filter(|hit| hit.point.section == 0)
            .map(|hit| {
                let text = layout.selected_text(TextSelection {
                    card: hit.card,
                    anchor: hit.point,
                    head: TextPoint {
                        offset: hit.point.offset + hit.advances.len(),
                        ..hit.point
                    },
                });
                (text, hit)
            })
            .collect();
        assert!(spans.iter().any(|(text, _)| text == "default_agent"));
        let (_, punctuation) = spans
            .iter()
            .find(|(text, _)| text.starts_with("）。"))
            .unwrap();
        let (_, code) = spans
            .iter()
            .rev()
            .find(|(text, _)| text == "build")
            .unwrap();
        assert!(
            (punctuation.rect.y - code.rect.y).abs() < punctuation.rect.h.max(code.rect.h) * 0.5
        );
        let code_end = code.x + code.advances.iter().sum::<f32>();
        assert!(punctuation.x - code_end >= 4.0);
    }
}

#[test]
fn collapsing_process_keeps_the_final_reply_clear_and_bottom_aligned() {
    let (mut app, turn) = test_panel(0);
    app.config.ui_animations = Some(true);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.event(Event::Delta(
        turn.clone(),
        "progress".into(),
        DeltaKind::Commentary,
        "Checking the files.\n\n".repeat(140),
    ));
    panel.event(Event::Delta(
        turn.clone(),
        "tool".into(),
        DeltaKind::Output,
        "Tool output".into(),
    ));
    panel.event(Event::Delta(
        turn.clone(),
        "final".into(),
        DeltaKind::Message,
        "Final **result** with `inline code`.\n\nAll checks complete.".into(),
    ));
    paint(&mut app);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnEnded(turn, TurnStatus::Completed));
    let chat = panel.transcript().unwrap();
    chat.layout_processes(true, true);
    assert!(chat.process_animating);
    let process = chat.first;
    let reply = process + 2;

    let mut reply_top: Option<f32> = None;
    for time in [PROCESS_COLLAPSE / 4, PROCESS_COLLAPSE / 2] {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        chat.cards[0].process_collapse = Some(super::super::animation::Clock::frozen(
            time,
            PROCESS_COLLAPSE,
        ));
        // A pending follow position from streaming must not compete with the collapse.
        chat.follow_smooth = true;
        chat.follow_pos = Some((process, 0.0));
        paint(&mut app);

        let panel = app.agent.as_mut().unwrap();
        let top = panel
            .text_hits
            .iter()
            .filter(|hit| hit.card == reply)
            .map(|hit| hit.rect.y)
            .reduce(f32::min)
            .expect("final reply stays visible during collapse");
        assert!(panel.text_hits.iter().any(|hit| hit.card == process));
        assert!(
            panel
                .text_hits
                .iter()
                .filter(|hit| hit.card == process)
                .all(|hit| hit.rect.bottom() + 1.0 <= top)
        );
        if let Some(previous) = reply_top {
            assert!((top - previous).abs() < 1.0);
        }
        reply_top = Some(top);
        assert!(!panel.transcript().unwrap().follow_animating);
    }
}

#[test]
fn long_user_message_expands_and_collapses_without_truncating_copy() {
    let (mut app, turn) = test_panel(0);
    let message = (1..=17)
        .map(|line| format!("行 {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    app.agent.as_mut().unwrap().event(Event::Item(
        turn,
        Item {
            id: "long-user".into(),
            kind: ItemKind::User,
            text: message.clone(),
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
    paint(&mut app);
    let first = |app: &App| {
        let chat = &app.agent.as_ref().unwrap().current().unwrap().transcript;
        let card = chat.cards.front().unwrap();
        (card.height, card.expanded)
    };
    // Five text rows, one toggle row, then the regular bubble padding and footer.
    assert_eq!(first(&app), (168.0, false));
    click_hit(&mut app, |hit| matches!(hit, Hit::CopyMessage(_)));
    assert_eq!(app.clipboard.copied.as_deref(), Some(message.as_str()));

    click_hit(&mut app, |hit| matches!(hit, Hit::Expand(_)));
    paint(&mut app);
    assert_eq!(first(&app), (408.0, true));
    click_hit(&mut app, |hit| matches!(hit, Hit::Expand(_)));
    paint(&mut app);
    assert_eq!(first(&app), (168.0, false));
    app.config.agent_user_message_preview_lines = Some(8);
    paint(&mut app);
    assert_eq!(first(&app), (228.0, false));
}

#[test]
fn stall_state_detects_idle_turn_respects_config_and_ignores_pending_approval() {
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    let started = panel.current().unwrap().last_activity.unwrap();
    let limit = Duration::from_secs(180);

    assert_eq!(
        panel.stall_state(started + Duration::from_secs(179), Some(limit)),
        None
    );
    assert_eq!(
        panel.stall_state(started + limit, Some(limit)),
        Some(StallReason::Idle)
    );
    assert_eq!(panel.stall_state(started + limit, None), None);

    panel.event(Event::Approval(Approval {
        id: 1,
        turn: turn.clone(),
        item: "cmd".into(),
        kind: winc_agent::ApprovalKind::Command,
        details: "cargo test".into(),
        command: None,
        reviewable: true,
        decisions: vec![ApprovalDecision::Accept, ApprovalDecision::Decline],
    }));
    let after_approval = panel.current().unwrap().last_activity.unwrap();
    assert_eq!(
        panel.stall_state(after_approval + limit + Duration::from_secs(60), Some(limit)),
        None
    );

    panel.event(Event::ApprovalResolved(1));
    let resumed = panel.current().unwrap().last_activity.unwrap();
    assert_eq!(panel.stall_state(resumed, Some(limit)), None);
    assert_eq!(
        panel.stall_state(resumed + limit, Some(limit)),
        Some(StallReason::Idle)
    );
}

#[test]
fn stall_state_escalates_hung_or_failed_stop_and_connecting() {
    let (mut app, turn) = test_panel(0);
    let (provider, commands, _) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.provider = Some(Box::new(provider));
    panel.event(Event::TurnStarted(None, turn.clone()));

    panel.stop();
    let stop_id = commands
        .borrow()
        .iter()
        .find_map(|(id, cmd)| matches!(cmd, Command::Stop(_)).then_some(*id))
        .expect("stop should submit Command::Stop");
    let stopped_at = panel.current().unwrap().stop_requested_at.unwrap();
    assert_eq!(
        panel.stall_state(stopped_at + Duration::from_secs(9), None),
        None
    );
    assert_eq!(
        panel.stall_state(stopped_at + STOP_STALL_TIMEOUT, None),
        Some(StallReason::Stopping)
    );

    panel.event(Event::RequestFailed(stop_id, Failure::Timeout));
    assert_eq!(
        panel.stall_state(Instant::now(), None),
        Some(StallReason::Stopping)
    );

    panel.connection = Connection::Connecting;
    let connect_at = Instant::now();
    panel.connecting_since = Some(connect_at);
    assert_eq!(
        panel.stall_state(connect_at + Duration::from_secs(29), None),
        None
    );
    assert_eq!(
        panel.stall_state(connect_at + CONNECT_STALL_TIMEOUT, None),
        Some(StallReason::Connecting)
    );
}

#[test]
fn force_reconnect_auto_retries_stalled_turn_without_output() {
    let (mut app, turn) = test_panel(0);
    let (provider, commands, _) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.provider = Some(Box::new(provider));
    panel.field.set_text("Explain why this test hangs");
    panel.send();
    let send_id = commands
        .borrow()
        .iter()
        .find_map(|(id, cmd)| matches!(cmd, Command::Send { .. }).then_some(*id))
        .expect("initial send");
    panel.event(Event::TurnStarted(Some(send_id), turn.clone()));
    assert!(panel.field.text().is_empty());
    assert!(!panel.current().unwrap().turn_has_output);

    panel.prepare_force_reconnect();
    assert!(panel.provider.is_none());
    assert!(panel.pending_retry.as_ref().is_some_and(|r| r.auto_send));

    let (next_provider, next_commands, _) = RecordingProvider::new();
    panel.provider = Some(Box::new(next_provider));
    panel.connection = Connection::Connecting;
    panel.event(Event::Ready {
        login_required: false,
    });
    let resume_id = next_commands
        .borrow()
        .iter()
        .find_map(|(id, cmd)| matches!(cmd, Command::Resume(s) if s == &turn.session).then_some(*id))
        .expect("reconnect should resume active session");
    let models_id = next_commands
        .borrow()
        .iter()
        .find_map(|(id, cmd)| matches!(cmd, Command::Models(None)).then_some(*id))
        .expect("reconnect should fetch models");

    panel.event(Event::SessionOpened(
        resume_id,
        Session {
            id: turn.session.clone(),
            cwd: PathBuf::from("/workspace"),
            title: "Session".into(),
            model: None,
            effort: None,
        },
        Vec::new(),
        None,
    ));
    // Waits until model discovery finishes before auto-retrying.
    assert!(
        !next_commands
            .borrow()
            .iter()
            .any(|(_, cmd)| matches!(cmd, Command::Send { .. }))
    );

    panel.event(Event::Models(models_id, Vec::new(), None));
    assert!(panel.pending_retry.is_none());
    assert!(next_commands.borrow().iter().any(|(_, cmd)| matches!(
        cmd,
        Command::Send { session, text, .. }
            if session == &turn.session && text == "Explain why this test hangs"
    )));
}

#[test]
fn force_reconnect_restores_draft_without_auto_sending_after_partial_output() {
    let (mut app, turn) = test_panel(0);
    let (provider, commands, _) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.provider = Some(Box::new(provider));
    panel.field.set_text("Refactor module safely");
    panel.send();
    let send_id = commands
        .borrow()
        .iter()
        .find_map(|(id, cmd)| matches!(cmd, Command::Send { .. }).then_some(*id))
        .expect("initial send");
    panel.event(Event::TurnStarted(Some(send_id), turn.clone()));
    panel.event(Event::Delta(
        turn.clone(),
        "msg-1".into(),
        DeltaKind::Message,
        "Started editing...".into(),
    ));
    assert!(panel.current().unwrap().turn_has_output);

    panel.prepare_force_reconnect();
    assert!(panel.pending_retry.as_ref().is_some_and(|r| !r.auto_send));

    let (next_provider, next_commands, _) = RecordingProvider::new();
    panel.provider = Some(Box::new(next_provider));
    panel.connection = Connection::Connecting;
    panel.event(Event::Ready {
        login_required: false,
    });
    let resume_id = next_commands
        .borrow()
        .iter()
        .find_map(|(id, cmd)| matches!(cmd, Command::Resume(s) if s == &turn.session).then_some(*id))
        .expect("reconnect should resume active session");
    let models_id = next_commands
        .borrow()
        .iter()
        .find_map(|(id, cmd)| matches!(cmd, Command::Models(None)).then_some(*id))
        .expect("reconnect should fetch models");

    panel.event(Event::SessionOpened(
        resume_id,
        Session {
            id: turn.session.clone(),
            cwd: PathBuf::from("/workspace"),
            title: "Session".into(),
            model: None,
            effort: None,
        },
        Vec::new(),
        None,
    ));
    panel.event(Event::Models(models_id, Vec::new(), None));

    assert!(panel.pending_retry.is_none());
    assert!(
        !next_commands
            .borrow()
            .iter()
            .any(|(_, cmd)| matches!(cmd, Command::Send { .. }))
    );
    assert_eq!(panel.field.text(), "Refactor module safely");
    assert_eq!(
        panel.error.as_deref(),
        Some(t!("agent-force-reconnected-draft"))
    );
}

#[test]
fn status_bar_switches_to_force_retry_button_when_stalled() {
    let (mut app, turn) = test_panel(0);
    app.config.agent_stall_timeout = Some(60);
    {
        let panel = app.agent.as_mut().unwrap();
        panel.event(Event::TurnStarted(None, turn));
        panel.current_mut().unwrap().last_activity =
            Instant::now().checked_sub(Duration::from_secs(120));
    }
    paint(&mut app);
    let panel = app.agent.as_ref().unwrap();
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::ForceReconnect))
    );
    assert!(!panel.hits.iter().any(|(_, hit)| matches!(hit, Hit::Stop)));
}

#[test]
fn restore_shell_tabs_populates_stubs_and_resumes_active_on_ready() {
    struct TestShell;
    impl crate::shell::ShellHost for TestShell {}

    let (mut app, _) = test_panel(0);
    app.shell = Some(Box::new(TestShell));
    app.config.agent_enabled = Some(true);
    app.config.agent_executable = Some("winc-nonexistent-test-cli".to_owned());
    let worktree = app
        .agent
        .as_ref()
        .and_then(|p| p.root.clone())
        .unwrap_or_else(|| PathBuf::from("/workspace"));
    if let Some(panel) = app.agent.as_mut() {
        panel.root = None;
        panel.workspace_root = None;
        panel.selected_worktree = None;
        panel.conversations.clear();
        panel.parked_backends.clear();
        panel.selected = None;
        panel.provider = None;
        panel.connection = Connection::Unavailable;
    }

    app.restore_shell_tabs(
        worktree.clone(),
        vec![
            crate::shell::ShellSavedTab {
                backend_key: "codex".to_owned(),
                session_id: "codex-real-1".to_owned(),
                title: "Restored Codex".to_owned(),
                active: true,
                order: 10,
            },
            crate::shell::ShellSavedTab {
                backend_key: "claude".to_owned(),
                session_id: "claude-real-2".to_owned(),
                title: "Restored Claude".to_owned(),
                active: false,
                order: 20,
            },
        ],
    );

    let (provider, commands, _) = RecordingProvider::new();
    {
        let panel = app.agent.as_mut().unwrap();
        assert_eq!(panel.backend, Backend::Codex);
        assert_eq!(panel.selected.as_deref(), Some("codex-real-1"));
        assert!(!panel.pending_new_session);
        let codex_conv = panel.conversations.get("codex-real-1").expect("codex stub");
        assert!(!codex_conv.loaded);
        assert_eq!(codex_conv.order, 10);
        assert_eq!(codex_conv.session.title, "Restored Codex");

        let parked = panel
            .parked_backends
            .get(&Backend::Claude)
            .expect("claude parked panel");
        let claude_conv = parked.conversations.get("claude-real-2").expect("claude stub");
        assert!(!claude_conv.loaded);
        assert_eq!(claude_conv.order, 20);
        assert_eq!(claude_conv.session.title, "Restored Claude");
        assert!(panel::next_global_session_order() > 20);

        panel.provider = Some(Box::new(provider));
        panel.event(Event::Ready {
            login_required: false,
        });
    }

    assert!(
        commands
            .borrow()
            .iter()
            .any(|(_, cmd)| matches!(cmd, Command::Resume(id) if id == "codex-real-1")),
        "Ready after restore_shell_tabs should resume active session ID"
    );
}

#[test]
fn prewarm_loads_inactive_tabs_silently_and_promotes_on_click() {
    let (provider, commands, _) = RecordingProvider::new();
    let mut panel = Panel::new();
    panel.backend = Backend::Codex;
    panel.connection = Connection::Ready;
    panel.provider = Some(Box::new(provider));
    for (id, order) in [("s1", 10), ("s2", 20), ("s3", 30)] {
        let mut conv = Conversation::new(Session {
            id: id.into(),
            cwd: PathBuf::from("/wt"),
            title: id.into(),
            model: None,
            effort: None,
        });
        conv.loaded = false;
        conv.order = order;
        panel.conversations.insert(id.into(), conv);
    }
    panel.selected = Some("s1".into());
    let resume_s1 = panel.submit(Command::Resume("s1".into())).unwrap();
    panel.opening = Some(Opening {
        request: resume_s1,
        send: false,
        is_new: false,
    });

    // 激活会话 s1 打开后，应自动静默预热 s3、s2（按 order 倒序）。
    panel.event(Event::SessionOpened(
        resume_s1,
        Session {
            id: "s1".into(),
            cwd: PathBuf::from("/wt"),
            title: "s1".into(),
            model: None,
            effort: None,
        },
        Vec::new(),
        None,
    ));
    assert_eq!(panel.selected.as_deref(), Some("s1"));
    assert_eq!(panel.preload_requests.len(), 2);
    let s3_req = panel
        .preload_requests
        .iter()
        .find_map(|(&req, sid)| (sid == "s3").then_some(req))
        .expect("s3 preloaded");
    let s2_req = panel
        .preload_requests
        .iter()
        .find_map(|(&req, sid)| (sid == "s2").then_some(req))
        .expect("s2 preloaded");

    // s3 预热完成：标记 loaded=true，但不能抢走当前选中的 s1。
    panel.event(Event::SessionOpened(
        s3_req,
        Session {
            id: "s3".into(),
            cwd: PathBuf::from("/wt"),
            title: "s3".into(),
            model: None,
            effort: None,
        },
        Vec::new(),
        None,
    ));
    assert_eq!(panel.selected.as_deref(), Some("s1"));
    assert!(panel.conversations["s3"].loaded);

    // 用户点击仍在预热中的 s2：立即高亮 s2 并提升请求，不重复发送 Resume。
    let resume_count_before = commands
        .borrow()
        .iter()
        .filter(|(_, cmd)| matches!(cmd, Command::Resume(id) if id == "s2"))
        .count();
    panel.choose("s2".into());
    assert_eq!(panel.selected.as_deref(), Some("s2"));
    assert_eq!(panel.opening.map(|o| o.request), Some(s2_req));
    let resume_count_after = commands
        .borrow()
        .iter()
        .filter(|(_, cmd)| matches!(cmd, Command::Resume(id) if id == "s2"))
        .count();
    assert_eq!(resume_count_before, resume_count_after);

    // s2 完成响应后正常变成 loaded 且保持选中。
    panel.event(Event::SessionOpened(
        s2_req,
        Session {
            id: "s2".into(),
            cwd: PathBuf::from("/wt"),
            title: "s2".into(),
            model: None,
            effort: None,
        },
        Vec::new(),
        None,
    ));
    assert_eq!(panel.selected.as_deref(), Some("s2"));
    assert!(panel.conversations["s2"].loaded);
}
