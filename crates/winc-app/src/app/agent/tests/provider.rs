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
        updated_at: None,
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
            updated_at: None,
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
            updated_at: None,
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
            updated_at: None,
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
            updated_at: None,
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
            updated_at: None,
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
            updated_at: None,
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
        .find_map(|(r, h)| matches!(h, Hit::ChooseSession(_, id) if id == "past-1").then_some(*r))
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
            updated_at: None,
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
            updated_at: None,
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
fn collapsing_process_transitions_the_final_reply_smoothly_to_top_reading_mode() {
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
    // First paint while only process cards exist so the user has seen the expanded process.
    paint(&mut app);
    let panel = app.agent.as_mut().unwrap();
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
    assert!(chat.reading_anchor.is_some());
    let process = chat.first;
    let reply = process + 2;

    let mut reply_tops = Vec::new();
    for time in [PROCESS_COLLAPSE / 4, PROCESS_COLLAPSE / 2, PROCESS_COLLAPSE] {
        let chat = app.agent.as_mut().unwrap().transcript().unwrap();
        chat.cards[0].process_collapse = Some(super::super::animation::Clock::frozen(
            time,
            PROCESS_COLLAPSE,
        ));
        paint(&mut app);

        let panel = app.agent.as_mut().unwrap();
        let top = panel
            .text_hits
            .iter()
            .filter(|hit| hit.card == reply)
            .map(|hit| hit.rect.y)
            .reduce(f32::min)
            .expect("final reply stays visible during collapse");
        assert!(
            panel
                .text_hits
                .iter()
                .filter(|hit| hit.card == process)
                .all(|hit| hit.rect.bottom() + 1.0 <= top)
        );
        reply_tops.push(top);
        assert!(!panel.transcript().unwrap().follow_animating);
    }
    assert!(
        reply_tops[1] <= reply_tops[0] && reply_tops[2] <= reply_tops[1],
        "final reply should glide smoothly upward toward top reading position: {reply_tops:?}"
    );
    let viewport_y = app.agent.as_ref().unwrap().viewport.y;
    assert!(
        reply_tops[2] >= viewport_y + PROCESS_ROW
            && reply_tops[2] <= viewport_y + PROCESS_ROW + 8.0,
        "final reply should settle directly below PROCESS_ROW: top={} viewport_y={viewport_y}",
        reply_tops[2]
    );
    assert!(!app.agent.as_mut().unwrap().transcript().unwrap().reading_animating);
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
        panel.stall_state(
            after_approval + limit + Duration::from_secs(60),
            Some(limit)
        ),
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
        .find_map(|(id, cmd)| {
            matches!(cmd, Command::Resume(s) if s == &turn.session).then_some(*id)
        })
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
            updated_at: None,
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
        .find_map(|(id, cmd)| {
            matches!(cmd, Command::Resume(s) if s == &turn.session).then_some(*id)
        })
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
            updated_at: None,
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
fn stall_state_relaxes_idle_timeout_while_tool_is_active() {
    assert_eq!(
        effective_idle_timeout(Duration::from_secs(180), false),
        Duration::from_secs(180)
    );
    assert_eq!(
        effective_idle_timeout(Duration::from_secs(180), true),
        ACTIVE_TOOL_IDLE_MIN_TIMEOUT
    );
    assert_eq!(
        effective_idle_timeout(Duration::from_secs(600), true),
        Duration::from_secs(1200)
    );
    assert_eq!(
        effective_idle_timeout(Duration::from_secs(1200), true),
        ACTIVE_TOOL_IDLE_MAX_TIMEOUT
    );
    assert_eq!(
        effective_idle_timeout(Duration::from_secs(2400), true),
        Duration::from_secs(2400)
    );

    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    let base = Duration::from_secs(180);
    let started = panel.current().unwrap().last_activity.unwrap();
    assert!(!panel.current().unwrap().has_active_tool());
    assert_eq!(panel.next_stall_wake(started, Some(base)), Some(started + base));
    assert_eq!(panel.stall_state(started + base, Some(base)), Some(StallReason::Idle));

    let cmd = Item {
        id: "cmd-1".into(),
        kind: ItemKind::Command,
        text: "cargo test --workspace".into(),
        output: String::new(),
        files: Vec::new(),
        file_stats: Vec::new(),
        status: "in_progress".into(),
        cwd: None,
        exit_code: None,
        duration_ms: None,
    };
    panel.event(Event::Item(turn.clone(), cmd.clone(), false));
    let tool_started = panel.current().unwrap().last_activity.unwrap();
    assert!(panel.current().unwrap().has_active_tool());
    assert_eq!(panel.stall_state(tool_started + base, Some(base)), None);
    assert_eq!(
        panel.stall_state(
            tool_started + ACTIVE_TOOL_IDLE_MIN_TIMEOUT - Duration::from_secs(1),
            Some(base)
        ),
        None
    );
    assert_eq!(
        panel.next_stall_wake(tool_started, Some(base)),
        Some(tool_started + ACTIVE_TOOL_IDLE_MIN_TIMEOUT)
    );
    assert_eq!(
        panel.stall_state(tool_started + ACTIVE_TOOL_IDLE_MIN_TIMEOUT, Some(base)),
        Some(StallReason::Idle)
    );
    assert_eq!(
        panel.stall_state(tool_started + ACTIVE_TOOL_IDLE_MIN_TIMEOUT, None),
        None
    );

    // 工具完成后恢复按基础阈值判定静默。
    let mut cmd_done = cmd;
    cmd_done.status = "completed".into();
    panel.event(Event::Item(turn, cmd_done, true));
    let finished = panel.current().unwrap().last_activity.unwrap();
    assert!(!panel.current().unwrap().has_active_tool());
    assert_eq!(
        panel.next_stall_wake(finished, Some(base)),
        Some(finished + base)
    );
    assert_eq!(
        panel.stall_state(finished + base, Some(base)),
        Some(StallReason::Idle)
    );
}

#[test]
fn force_reconnect_does_not_auto_send_with_active_tool() {
    let (mut app, turn) = test_panel(0);
    let (provider, commands, _) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.provider = Some(Box::new(provider));
    panel.field.set_text("Run long build");
    panel.send();
    let send_id = commands
        .borrow()
        .iter()
        .find_map(|(id, cmd)| matches!(cmd, Command::Send { .. }).then_some(*id))
        .expect("initial send");
    panel.event(Event::TurnStarted(Some(send_id), turn.clone()));
    panel.event(Event::Item(
        turn,
        Item {
            id: "cmd-long".into(),
            kind: ItemKind::Command,
            text: "cargo build --release".into(),
            output: String::new(),
            files: Vec::new(),
            file_stats: Vec::new(),
            status: "in_progress".into(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
        },
        false,
    ));
    // 即使标记为尚无文本输出，只要存在活跃工具调用也不应自动重发。
    panel.current_mut().unwrap().turn_has_output = false;

    panel.prepare_force_reconnect();
    assert!(panel.pending_retry.as_ref().is_some_and(|r| !r.auto_send));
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
        Some("bot-a".into()),
        vec![crate::shell::ShellSavedTab {
            bot_id: Some("bot-a".into()),
            backend_key: "codex".to_owned(),
            session_id: "codex-real-1".to_owned(),
            title: "Restored Codex".to_owned(),
            active: true,
            order: 10,
        }],
    );
    let (bot_provider, bot_commands, _) = RecordingProvider::new();
    {
        let panel = app.agent.as_mut().unwrap();
        assert_eq!(panel.owner_bot_id.as_deref(), Some("bot-a"));
        assert_eq!(panel.backend, Backend::Codex);
        panel.provider = Some(Box::new(bot_provider));
        panel.event(Event::Ready {
            login_required: false,
        });
    }
    assert!(
        bot_commands
            .borrow()
            .iter()
            .any(|(_, cmd)| matches!(cmd, Command::Resume(id) if id == "codex-real-1")),
        "Ready after restore_shell_tabs should resume active session ID"
    );
    app.restore_shell_tabs(
        worktree.clone(),
        None,
        vec![crate::shell::ShellSavedTab {
            bot_id: None,
            backend_key: "claude".to_owned(),
            session_id: "claude-real-2".to_owned(),
            title: "Restored Claude".to_owned(),
            active: true,
            order: 20,
        }],
    );
    assert!(app.bot_agents.contains_key(&(worktree.clone(), "bot-a".into())));
    assert!(app.agent.as_ref().unwrap().owner_bot_id.is_none());
    let tabs = app.collect_shell_agent_sessions();
    assert!(tabs.iter().all(|tab| tab.completed_at.is_none()));
    assert_eq!(
        tabs.iter()
            .find(|s| s.id == "codex-real-1")
            .unwrap()
            .bot_id
            .as_deref(),
        Some("bot-a")
    );
    assert!(
        tabs.iter()
            .find(|s| s.id == "claude-real-2")
            .unwrap()
            .bot_id
            .is_none()
    );
    // Active panel tab list contains only the ordinary workspace scope.
    let active_tabs = app.agent.as_ref().unwrap().session_tabs();
    assert_eq!(active_tabs.len(), 1);
    assert_eq!(active_tabs[0].id, "claude-real-2");
    assert!(!app.agent.as_ref().unwrap().conversations["claude-real-2"].loaded);
    assert_eq!(
        app.agent.as_ref().unwrap().conversations["claude-real-2"]
            .session
            .title,
        "Restored Claude"
    );
    assert!(panel::next_global_session_order() > 20);
}

#[test]
fn new_session_button_inside_bot_panel_delegates_to_shell_host() {
    use std::cell::RefCell;
    use std::rc::Rc;

    type Call = (String, String);
    struct RecordingShell(Rc<RefCell<Vec<Call>>>);
    impl crate::shell::ShellHost for RecordingShell {
        fn on_new_bot_session(
            &mut self,
            _ctx: &mut crate::shell::HostContext<'_>,
            bot_id: String,
            backend_key: String,
        ) {
            self.0.borrow_mut().push((bot_id, backend_key));
        }
    }

    let calls = Rc::new(RefCell::new(Vec::new()));
    let (mut app, _) = test_panel(0);
    app.shell = Some(Box::new(RecordingShell(Rc::clone(&calls))));
    app.config.agent_enabled = Some(true);
    let hit_rect = Rect::new(20.0, 40.0, 40.0, 20.0);
    app.shell_meta.agent_rect = Some(Rect::new(0.0, 0.0, 300.0, 400.0));
    {
        let panel = app.agent.as_mut().unwrap();
        panel.shown = true;
        panel.owner_bot_id = Some("bot-repo".into());
        panel.workspace_root = Some(PathBuf::from("/shared-repo"));
        panel.rects.body = Rect::new(0.0, 0.0, 300.0, 400.0);
        panel.client_picker_open = true;
        panel.hits = vec![(hit_rect, Hit::NewSessionWithBackend(Backend::Claude))];
    }
    assert!(app.agent_click(hit_rect.x + 2.0, hit_rect.y + 2.0));
    assert_eq!(
        *calls.borrow(),
        vec![("bot-repo".to_owned(), "claude".to_owned())]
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
            updated_at: None,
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
            updated_at: None,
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
            updated_at: None,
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
            updated_at: None,
        },
        Vec::new(),
        None,
    ));
    assert_eq!(panel.selected.as_deref(), Some("s2"));
    assert!(panel.conversations["s2"].loaded);
}

#[test]
fn shell_bot_and_worktree_contexts_restore_independently_for_every_backend() {
    struct TestShell;
    impl crate::shell::ShellHost for TestShell {}

    for backend in [
        Backend::Codex,
        Backend::Claude,
        Backend::Antigravity,
        Backend::OpenCode,
    ] {
        let (mut app, _) = test_panel(0);
        app.shell = Some(Box::new(TestShell));
        app.config.agent_enabled = Some(true);
        app.agent = None;
        let ordinary = PathBuf::from("G:/code/Winc");
        let bot = PathBuf::from("C:/Users/test/AppData/Local/winc/ade-bots/bot-2");
        for (root, bot_id, sid) in [
            (&bot, Some("bot-2"), "bot-saved"),
            (&ordinary, None, "ordinary-saved"),
        ] {
            app.restore_shell_tabs(
                root.clone(),
                bot_id.map(str::to_owned),
                vec![crate::shell::ShellSavedTab {
                    bot_id: bot_id.map(str::to_owned),
                    backend_key: backend.key().into(),
                    session_id: sid.into(),
                    title: sid.into(),
                    active: true,
                    order: 1,
                }],
            );
            let panel = app.agent.as_mut().unwrap();
            assert_eq!(panel.root.as_ref(), Some(root));
            assert_eq!(panel.workspace_root.as_ref(), Some(root));
            assert_eq!(panel.conversations[sid].session.cwd, *root);
            assert_eq!(panel.conversations[sid].bot_id.as_deref(), bot_id);
            let (provider, commands, _) = RecordingProvider::new();
            panel.provider = Some(Box::new(provider));
            panel.connection = Connection::Ready;
            panel.opening = None;
            app.new_shell_session(
                root.clone(),
                backend.key(),
                bot_id.map(|_| "private context".into()),
                bot_id.map(str::to_owned),
            );
            let panel = app.agent.as_mut().unwrap();
            assert_eq!(panel.pending_bot_id.as_deref(), bot_id);
            assert_eq!(
                panel.pending_system_prompt.as_deref(),
                bot_id.map(|_| "private context")
            );
            let req = commands
                .borrow()
                .iter()
                .find_map(|(req, cmd)| matches!(cmd, Command::NewSession).then_some(*req))
                .unwrap();
            panel.event(Event::SessionOpened(
                req,
                Session {
                    id: format!("{sid}-new"),
                    cwd: root.clone(),
                    title: "new".into(),
                    model: None,
                    effort: None,
                    updated_at: None,
                },
                vec![],
                None,
            ));
            assert_eq!(
                panel.conversations[&format!("{sid}-new")].bot_id.as_deref(),
                bot_id
            );
        }
        for (root, bot_id, sid) in [
            (&bot, Some("bot-2"), "bot-saved"),
            (&ordinary, None, "ordinary-saved"),
            (&bot, Some("bot-2"), "bot-saved"),
        ] {
            app.mount_shell_agent_scoped(
                root.clone(),
                bot_id.map(str::to_owned),
                Some(backend.key()),
                None,
            );
            let panel = app.agent.as_ref().unwrap();
            assert_eq!(panel.root.as_ref(), Some(root));
            assert_eq!(panel.workspace_root.as_ref(), Some(root));
            assert_eq!(panel.selected_worktree.as_ref(), Some(root));
            assert!(panel.conversations.contains_key(sid));
            for conv in panel.conversations.values() {
                assert_eq!(conv.session.cwd, *root);
                assert_eq!(conv.bot_id.as_deref(), bot_id);
            }
            if root == &bot {
                assert!(app.worktree_agents.contains_key(&ordinary));
            } else {
                assert!(app.bot_agents.contains_key(&(bot.clone(), "bot-2".into())));
            }
        }
    }
}

#[test]
fn mount_shell_agent_does_not_auto_create_session_until_explicit_new() {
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

    app.mount_shell_agent(worktree.clone(), None, None);

    let (provider, commands, _) = RecordingProvider::new();
    {
        let panel = app.agent.as_mut().unwrap();
        assert!(!panel.pending_new_session);
        assert!(!panel.auto_create_session);
        panel.provider = Some(Box::new(provider));
        panel.event(Event::Ready {
            login_required: false,
        });
    }

    assert!(
        !commands
            .borrow()
            .iter()
            .any(|(_, cmd)| matches!(cmd, Command::NewSession)),
        "mounting a worktree without clicking + must not create a new session"
    );

    // Explicit + path still creates a new session immediately when Ready.
    app.new_shell_session(worktree, "codex", None, None);
    assert!(
        commands
            .borrow()
            .iter()
            .any(|(_, cmd)| matches!(cmd, Command::NewSession)),
        "explicit new_shell_session (+) must create a new session"
    );
}

#[test]
fn background_completion_requires_a_successful_live_turn() {
    for status in [
        TurnStatus::Failed,
        TurnStatus::Interrupted,
        TurnStatus::Completed,
    ] {
        let (mut app, key) = test_panel(0);
        let panel = app.agent.as_mut().unwrap();
        panel.event(Event::TurnStarted(None, key.clone()));
        assert!(panel.session_tabs()[0].completed_at.is_none());
        panel.event(Event::TurnEnded(key, status));
        assert_eq!(
            panel.session_tabs()[0].completed_at.is_some(),
            status == TurnStatus::Completed
        );
    }
}

#[test]
fn shell_bot_threads_keep_owner_when_sharing_a_worktree() {
    struct TestShell;
    impl crate::shell::ShellHost for TestShell {}
    let (mut app, _) = test_panel(0);
    app.shell = Some(Box::new(TestShell));
    app.config.agent_enabled = Some(true);
    let path = PathBuf::from("/shared");
    let panel = app.agent.as_mut().unwrap();
    panel.workspace_root = Some(path.clone());
    panel.root = Some(path.clone());
    panel.connection = Connection::Ready;
    panel.provider = Some(Box::new(RecordingProvider::new().0));
    panel.conversations.clear();
    panel.selected = None;
    for (id, owner) in [("first", Some("a")), ("second", Some("b")), ("plain", None)] {
        app.new_shell_session(path.clone(), "codex", None, owner.map(str::to_owned));
        let panel = app.agent.as_mut().unwrap();
        panel.provider = Some(Box::new(RecordingProvider::new().0));
        panel.connection = Connection::Ready;
        if panel.opening.is_none() && panel.pending_new_session {
            panel.pending_new_session = false;
            panel.new_conversation(false);
        }
        let request = panel.opening.unwrap().request;
        assert_eq!(panel.session_tabs().len(), 1);
        assert_eq!(
            panel
                .session_tabs()
                .iter()
                .find(|s| s.active)
                .unwrap()
                .bot_id
                .as_deref(),
            owner
        );
        panel.event(Event::SessionOpened(
            request,
            Session {
                id: id.into(),
                cwd: path.clone(),
                title: id.into(),
                model: None,
                effort: None,
                updated_at: None,
            },
            Vec::new(),
            None,
        ));
    }
    let tabs = app.collect_shell_agent_sessions();
    assert_eq!(tabs.len(), 3);
    for (id, owner) in [("first", Some("a")), ("second", Some("b")), ("plain", None)] {
        assert_eq!(
            tabs.iter().find(|s| s.id == id).unwrap().bot_id.as_deref(),
            owner
        );
    }
    app.open_shell_session(path.clone(), Some("a".into()), "codex", "first".into());
    assert_eq!(
        app.agent.as_ref().unwrap().selected.as_deref(),
        Some("first")
    );
    assert_eq!(app.agent.as_ref().unwrap().owner_bot_id.as_deref(), Some("a"));
    assert_eq!(app.agent.as_ref().unwrap().session_tabs().len(), 1);
    app.close_shell_session(path, Some("b".into()), "codex", "second");
    let remaining = app.collect_shell_agent_sessions();
    assert_eq!(remaining.len(), 2);
    assert!(!remaining.iter().any(|s| s.id == "second"));
}

#[test]
fn dispatch_shell_session_forwards_model_effort_and_permissions() {
    struct TestShell;
    impl crate::shell::ShellHost for TestShell {}

    let (mut app, _) = test_panel(0);
    app.shell = Some(Box::new(TestShell));
    app.config.agent_enabled = Some(true);
    let path = PathBuf::from("/dispatch-wt");
    let panel = app.agent.as_mut().unwrap();
    panel.workspace_root = Some(path.clone());
    panel.root = Some(path.clone());
    panel.connection = Connection::Ready;
    panel.provider = Some(Box::new(RecordingProvider::new().0));
    panel.conversations.clear();
    panel.selected = None;

    app.dispatch_shell_session(
        path.clone(),
        "codex",
        "dispatch-42".to_owned(),
        "[bot-2] feat/args".to_owned(),
        "run checks".to_owned(),
        Vec::new(),
        Some("gpt-5.4".to_owned()),
        Some("high".to_owned()),
        Some("skip".to_owned()),
    );

    let panel = app.agent.as_mut().unwrap();
    let pending = panel
        .dispatch_queue
        .back()
        .expect("dispatch should be queued");
    assert_eq!(pending.dispatch_id, "dispatch-42");
    assert_eq!(pending.title, "[bot-2] feat/args");
    assert_eq!(pending.brief, "run checks");
    assert_eq!(pending.model.as_deref(), Some("gpt-5.4"));
    assert_eq!(pending.effort.as_deref(), Some("high"));
    assert_eq!(pending.permissions, Some(PermissionMode::FullAccess));
    assert_eq!(pending.skip_permissions, Some(true));
}

#[test]
fn session_tabs_emit_queued_dispatches_before_ready_without_duplicates() {
    let mut panel = Panel::new();
    panel.backend = Backend::Codex;
    panel.connection = Connection::Connecting;
    panel.opening = None;
    panel.pending_new_session = false;
    panel.selected = None;
    panel.dispatch_queue.push_back(PendingDispatch {
        dispatch_id: "d-1".to_owned(),
        title: "[bot-2] fix nav".to_owned(),
        brief: "fix it".to_owned(),
        model: None,
        effort: None,
        permissions: None,
        skip_permissions: None,
    });
    panel.dispatch_queue.push_back(PendingDispatch {
        dispatch_id: "d-2".to_owned(),
        title: "   ".to_owned(),
        brief: "second".to_owned(),
        model: None,
        effort: None,
        permissions: None,
        skip_permissions: None,
    });

    let tabs = panel.session_tabs();
    assert_eq!(tabs.len(), 2);
    assert_eq!(tabs[0].id, "__pending__:codex:dispatch:d-1");
    assert_eq!(tabs[0].dispatch_id.as_deref(), Some("d-1"));
    assert_eq!(tabs[0].title, "[bot-2] fix nav");
    assert!(tabs[0].running);
    assert!(!tabs[0].active, "queued dispatch must not steal focus");
    assert_eq!(tabs[1].id, "__pending__:codex:dispatch:d-2");
    assert_eq!(tabs[1].dispatch_id.as_deref(), Some("d-2"));
    assert_eq!(tabs[1].title, Backend::Codex.name());
    assert!(tabs[1].running);
    assert!(!tabs[1].active);

    // 即使 opening 已发起或 pending_new_session 为 true，也不能重复发射两条占位行。
    panel.pending_new_session = true;
    panel.dispatch_opening = true;
    panel.opening = Some(Opening {
        request: 99,
        send: false,
        is_new: true,
    });
    let tabs_opening = panel.session_tabs();
    assert_eq!(tabs_opening.len(), 2);
    assert_eq!(tabs_opening[0].id, "__pending__:codex:dispatch:d-1");
    assert_eq!(tabs_opening[0].dispatch_id.as_deref(), Some("d-1"));
    assert!(tabs_opening[0].active);
    assert!(!tabs_opening[1].active);
}

#[test]
fn open_shell_session_switches_parked_backend_without_creating_new_session() {
    struct TestShell;
    impl crate::shell::ShellHost for TestShell {}

    let (mut app, _) = test_panel(0);
    app.shell = Some(Box::new(TestShell));
    app.config.agent_enabled = Some(true);
    let worktree = PathBuf::from("/workspace");
    let (codex_provider, codex_commands, _) = RecordingProvider::new();
    let (claude_provider, claude_commands, _) = RecordingProvider::new();
    {
        let panel = app.agent.as_mut().unwrap();
        panel.backend = Backend::Codex;
        panel.root = Some(worktree.clone());
        panel.workspace_root = Some(worktree.clone());
        panel.selected_worktree = Some(worktree.clone());
        panel.standalone = false;
        panel.auto_create_session = false;
        panel.connection = Connection::Ready;
        panel.provider = Some(Box::new(codex_provider));
        panel.conversations.clear();
        panel.conversations.insert(
            "codex-1".into(),
            Conversation::new(Session {
                id: "codex-1".into(),
                cwd: worktree.clone(),
                title: "Codex thread".into(),
                model: None,
                effort: None,
                updated_at: None,
            }),
        );
        panel.selected = Some("codex-1".into());

        let mut parked_claude = Panel::new();
        parked_claude.backend = Backend::Claude;
        parked_claude.root = Some(worktree.clone());
        parked_claude.workspace_root = Some(worktree.clone());
        parked_claude.selected_worktree = Some(worktree.clone());
        parked_claude.standalone = false;
        parked_claude.auto_create_session = false;
        parked_claude.connection = Connection::Ready;
        parked_claude.provider = Some(Box::new(claude_provider));
        let mut claude_conv = Conversation::new(Session {
            id: "claude-2".into(),
            cwd: worktree.clone(),
            title: "Claude thread".into(),
            model: None,
            effort: None,
            updated_at: None,
        });
        claude_conv.loaded = false;
        parked_claude
            .conversations
            .insert("claude-2".into(), claude_conv);
        parked_claude.selected = Some("claude-2".into());
        panel
            .parked_backends
            .insert(Backend::Claude, Box::new(parked_claude));
    }

    app.open_shell_session(worktree, None, "claude", "claude-2".into());

    let panel = app.agent.as_ref().unwrap();
    assert_eq!(panel.backend, Backend::Claude);
    assert_eq!(panel.selected.as_deref(), Some("claude-2"));
    assert!(panel.conversations.contains_key("claude-2"));
    assert!(!panel.pending_new_session);
    assert!(
        panel
            .parked_backends
            .get(&Backend::Codex)
            .is_some_and(|p| p.conversations.contains_key("codex-1"))
    );
    assert!(
        claude_commands
            .borrow()
            .iter()
            .any(|(_, cmd)| matches!(cmd, Command::Resume(id) if id == "claude-2"))
    );
    assert!(
        !claude_commands
            .borrow()
            .iter()
            .any(|(_, cmd)| matches!(cmd, Command::NewSession))
    );
    assert!(
        !codex_commands
            .borrow()
            .iter()
            .any(|(_, cmd)| matches!(cmd, Command::NewSession))
    );
}

#[test]
fn restore_shell_tabs_failed_auto_resume_does_not_create_new_session() {
    struct TestShell;
    impl crate::shell::ShellHost for TestShell {}

    let (mut app, _) = test_panel(0);
    app.shell = Some(Box::new(TestShell));
    app.config.agent_enabled = Some(true);
    app.config.agent_executable = Some("winc-nonexistent-test-cli".to_owned());
    let worktree = PathBuf::from("/workspace");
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
        worktree,
        None,
        vec![crate::shell::ShellSavedTab {
            bot_id: None,
            backend_key: "codex".to_owned(),
            session_id: "stale-id".to_owned(),
            title: "Stale".to_owned(),
            active: true,
            order: 10,
        }],
    );

    let (provider, commands, _) = RecordingProvider::new();
    {
        let panel = app.agent.as_mut().unwrap();
        panel.provider = Some(Box::new(provider));
        panel.event(Event::Ready {
            login_required: false,
        });
        let req = panel.auto_resume_request.expect("auto resume request");
        panel.event(Event::RequestFailed(req, Failure::Rejected(-32600)));
        assert!(panel.conversations.is_empty());
        assert!(panel.selected.is_none());
    }
    assert!(
        !commands
            .borrow()
            .iter()
            .any(|(_, cmd)| matches!(cmd, Command::NewSession)),
        "failed auto-resume in ADE mode must not silently spawn a new session"
    );
}

#[test]
fn shell_review_file_open_displays_tab_without_hold_or_animation() {
    struct TestShell {
        opened: std::rc::Rc<std::cell::Cell<usize>>,
    }
    impl crate::shell::ShellHost for TestShell {
        fn on_file_opened(
            &mut self,
            _ctx: &mut crate::shell::HostContext<'_>,
            source: crate::shell::ShellFileOpenSource,
        ) {
            if source == crate::shell::ShellFileOpenSource::Agent {
                self.opened.set(self.opened.get() + 1);
            }
        }
    }

    let base = test_temp_dir("shell-review-instant-open");
    let file = base.join("demo.rs");
    std::fs::write(&file, "fn main() {}\n").unwrap();

    let (mut app, _) = test_panel(0);
    let opened = std::rc::Rc::new(std::cell::Cell::new(0));
    app.shell = Some(Box::new(TestShell {
        opened: opened.clone(),
    }));
    app.agent.as_mut().unwrap().root = Some(base.clone());
    app.tabs.known = Some(Vec::new());
    app.disk.loads.held = true;

    app.finish_agent_link(
        base.clone(),
        Some(file.clone()),
        Link::from_path(file),
        false,
    );

    assert_eq!(opened.get(), 1, "shell review pane must open immediately");
    assert!(
        app.disk.loads.since.is_none() && !app.disk.loads.held,
        "ADE review open must not defer the first frame for pending file load"
    );
    let id = app.editor.active().expect("review tab must exist").id;
    assert!(
        app.tabs
            .known
            .as_ref()
            .is_some_and(|known| known.contains(&id)),
        "review tab must be known immediately so TAB_SLIDE grow animation is skipped"
    );
    assert!(
        app.tabs.opening.is_empty(),
        "review tab must not start a grow/fade opening animation"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn shell_mode_disables_agent_guard_and_switches_lock_between_review_and_editor() {
    struct LockShell {
        editor_rect: Option<Rect>,
        review: bool,
    }
    impl crate::shell::ShellHost for LockShell {
        fn on_file_opened(
            &mut self,
            _: &mut crate::shell::HostContext<'_>,
            source: crate::shell::ShellFileOpenSource,
        ) {
            self.review = matches!(source, crate::shell::ShellFileOpenSource::Agent);
        }

        fn frame_meta(&self, _viewport: (f32, f32)) -> crate::shell::FrameMeta {
            crate::shell::FrameMeta {
                editor_rect: self.editor_rect,
                editor_review: self.review,
                ..Default::default()
            }
        }
    }

    let base = test_temp_dir("shell-review-editor-lock");
    let file = base.join("demo.rs");
    std::fs::write(&file, "fn main() {}\n").unwrap();

    let (mut app, _) = test_panel(0);
    app.shell = Some(Box::new(LockShell {
        editor_rect: Some(Rect::new(260.0, 6.0, 600.0, 600.0)),
        review: false,
    }));
    app.refresh_shell_meta((1200.0, 800.0));
    app.sync_agent_guard();
    assert!(
        !app.agent_guard_active(),
        "ADE shell mode must not activate the legacy Agent sidebar global lock"
    );

    app.open_path(&file);
    app.notify_shell_file_opened(crate::shell::ShellFileOpenSource::Agent);
    assert!(app.editor.all_locked());
    assert_eq!(
        app.with_shell(|_, ctx| ctx.editor_lock).flatten(),
        Some(crate::shell::ShellEditorLock {
            locked: true,
            toggleable: true,
        })
    );

    // Clicking the status bar lock button in Review unlocks the document.
    app.with_shell(|_, ctx| {
        ctx.actions.toggle_editor_lock = true;
    });
    assert_eq!(
        app.with_shell(|_, ctx| ctx.editor_lock).flatten(),
        Some(crate::shell::ShellEditorLock {
            locked: false,
            toggleable: true,
        })
    );

    // Opening from the right-side file tree enters Editor mode unlocked by default.
    app.notify_shell_file_opened(crate::shell::ShellFileOpenSource::Agent);
    assert!(app.editor.all_locked());
    app.notify_shell_file_opened(crate::shell::ShellFileOpenSource::Tools);
    assert!(!app.editor.all_locked());
    assert_eq!(
        app.with_shell(|_, ctx| ctx.editor_lock).flatten(),
        Some(crate::shell::ShellEditorLock {
            locked: false,
            toggleable: true,
        })
    );

    // Clicking the status bar lock button in Editor locks and unlocks the active document.
    app.with_shell(|_, ctx| {
        ctx.actions.toggle_editor_lock = true;
    });
    assert_eq!(
        app.with_shell(|_, ctx| ctx.editor_lock).flatten(),
        Some(crate::shell::ShellEditorLock {
            locked: true,
            toggleable: true,
        })
    );
    app.with_shell(|_, ctx| {
        ctx.actions.toggle_editor_lock = true;
    });
    assert_eq!(
        app.with_shell(|_, ctx| ctx.editor_lock).flatten(),
        Some(crate::shell::ShellEditorLock {
            locked: false,
            toggleable: true,
        })
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn shell_mode_exposes_git_status_and_places_bottom_git_panel_and_branch_picker() {
    struct GitShell {
        branch_rect: Option<Rect>,
    }
    impl crate::shell::ShellHost for GitShell {
        fn frame_meta(&self, _viewport: (f32, f32)) -> crate::shell::FrameMeta {
            crate::shell::FrameMeta {
                git_branch_rect: self.branch_rect,
                ..Default::default()
            }
        }
    }

    let (mut app, _) = test_panel(0);
    app.config.git_enabled = Some(true);
    app.config.git_log_placement = Some(winc_config::LogPlacement::Panel);
    app.git.panel.docked = true;
    app.layout.window = Rect::new(0.0, 0.0, 1280.0, 800.0);
    let branch_rect = Rect::new(1080.0, 777.0, 96.0, 20.0);
    app.shell = Some(Box::new(GitShell {
        branch_rect: Some(branch_rect),
    }));
    app.refresh_shell_meta((1280.0, 800.0));
    app.apply_shell_layout();

    app.git.root = Some(PathBuf::from("G:/fake-repo"));
    app.git.status = Some(winc_editor::git::Status {
        head: Some(winc_editor::git::Head::Branch("feat/ade".to_owned())),
        ahead: 2,
        behind: 1,
        ..Default::default()
    });

    let git = app.with_shell(|_, ctx| ctx.git.clone()).unwrap();
    assert_eq!(git.branch.as_deref(), Some("feat/ade"));
    assert_eq!(git.ahead, 2);
    assert_eq!(git.behind, 1);
    assert!(git.panel_available);
    assert!(!git.panel_open);
    assert_eq!(git.panel_cut, 0.0);

    // Open docked Git log panel in shell mode without an active editor.
    app.with_shell(|_, ctx| {
        ctx.actions.toggle_git_panel = true;
    });
    app.git.panel.motion = None;
    app.apply_shell_layout();
    assert!(app.git_panel_shown());
    let expected_bottom = app.layout.window.bottom() - winc_theme::STATUS_HEIGHT;
    assert!((app.layout.git_panel.bottom() - expected_bottom).abs() < 0.01);
    assert!((app.layout.git_divider.bottom() - app.layout.git_panel.y).abs() < 0.01);
    let git_open = app.with_shell(|_, ctx| ctx.git.clone()).unwrap();
    assert!(git_open.panel_open);
    assert!((git_open.panel_cut - (app.layout.git_panel.h + winc_theme::ISLAND_GAP)).abs() < 0.01);

    // Dragging the bottom Git panel divider works in shell mode even when editor_rect is None.
    app.drag_git_panel(260.0);
    app.place_git_panel();
    assert!((app.layout.git_panel.h - 260.0).abs() < 0.01);

    // Maximizing covers cards below TOP_BAR_END and releases bottom_cut.
    app.toggle_git_panel_full();
    app.place_git_panel();
    assert!((app.layout.git_panel.y - winc_theme::TOP_BAR_END).abs() < 0.01);
    assert_eq!(app.with_shell(|_, ctx| ctx.git.panel_cut).unwrap(), 0.0);

    // Clicking the shell status-bar branch chip anchors the native branch picker above it.
    app.with_shell(|_, ctx| {
        ctx.actions.toggle_git_branch_picker = Some(branch_rect);
    });
    app.place_git_picker();
    assert!(app.branch_picker_from(crate::app::GitAnchor::Status));
    assert!(
        app.hits
            .status
            .iter()
            .any(|&(r, item)| r == branch_rect && item == crate::app::StatusItem::Branch)
    );
    assert!(app.layout.picker.h > 0.0);
    assert!(app.layout.picker.bottom() <= branch_rect.y);
}

#[test]
fn collect_shell_agent_sessions_keeps_parked_selected_in_worktree() {
    let (mut app, _) = test_panel(0);
    let active_ws = PathBuf::from("/workspace-active");
    let parked_ws = PathBuf::from("/workspace-parked");

    {
        let panel = app.agent.as_mut().unwrap();
        panel.backend = Backend::Codex;
        panel.root = Some(active_ws.clone());
        panel.workspace_root = Some(active_ws.clone());
        panel.selected_worktree = Some(active_ws.clone());
        panel.pending_new_session = false;
        for id in ["active-1", "active-2"] {
            panel.conversations.insert(
                id.into(),
                Conversation::new(Session {
                    id: id.into(),
                    cwd: active_ws.clone(),
                    title: id.into(),
                    model: None,
                    effort: None,
                    updated_at: None,
                }),
            );
        }
        panel.selected = Some("active-1".into());
    }

    let (mut parked_app, _) = test_panel(0);
    let mut parked_panel = parked_app.agent.take().unwrap();
    parked_panel.backend = Backend::Codex;
    parked_panel.root = Some(parked_ws.clone());
    parked_panel.workspace_root = Some(parked_ws.clone());
    parked_panel.selected_worktree = Some(parked_ws.clone());
    parked_panel.pending_new_session = false;
    for (id, order) in [("parked-1", 10), ("parked-2", 20)] {
        let mut conv = Conversation::new(Session {
            id: id.into(),
            cwd: parked_ws.clone(),
            title: id.into(),
            model: None,
            effort: None,
            updated_at: None,
        });
        conv.order = order;
        parked_panel.conversations.insert(id.into(), conv);
    }
    parked_panel.selected = Some("parked-1".into());
    app.worktree_agents.insert(
        parked_ws.clone(),
        crate::app::agent::WorktreeAgentContext::new(Some(parked_panel)),
    );

    let tabs = app.collect_shell_agent_sessions();
    let find = |id: &str| tabs.iter().find(|s| s.id == id).unwrap();

    // Active workspace: only the selected tab is foreground active.
    assert!(find("active-1").active);
    assert!(find("active-1").selected_in_worktree);
    assert!(!find("active-2").active);
    assert!(!find("active-2").selected_in_worktree);

    // Parked workspace: active is always false, but selected_in_worktree stays true on the selected tab.
    assert!(!find("parked-1").active);
    assert!(find("parked-1").selected_in_worktree);
    assert!(!find("parked-2").active);
    assert!(!find("parked-2").selected_in_worktree);
}

#[test]
fn antigravity_set_mode_does_not_reconnect_provider() {
    let (mut app, _) = test_panel(0);
    let (provider, commands, _) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.backend = Backend::Antigravity;
    panel.connection = Connection::Ready;
    panel.provider = Some(Box::new(provider));
    let mut s1 = Conversation::new(Session {
        id: "s1".into(),
        cwd: PathBuf::from("/workspace"),
        title: "Session 1".into(),
        model: None,
        effort: None,
        updated_at: None,
    });
    s1.loaded = true;
    s1.modes = vec![
        ModeOption {
            id: "default".into(),
            name: "Ask".into(),
            description: String::new(),
        },
        ModeOption {
            id: "auto".into(),
            name: "Auto".into(),
            description: String::new(),
        },
    ];
    s1.mode = Some("default".into());
    panel.conversations.insert("s1".into(), s1);
    panel.selected = Some("s1".into());
    panel.catalog.history.push(Session {
        id: "s1".into(),
        cwd: PathBuf::from("/workspace"),
        title: "Session 1".into(),
        model: None,
        effort: None,
        updated_at: None,
    });
    let history_len = panel.catalog.history.len();

    panel.choose_mode("auto".into());

    assert!(matches!(panel.connection, Connection::Ready));
    assert!(panel.provider.is_some());
    assert!(panel.conversations.get("s1").unwrap().loaded);
    assert_eq!(panel.catalog.history.len(), history_len);
    assert!(
        commands
            .borrow()
            .iter()
            .any(|(_, cmd)| matches!(cmd, Command::SetMode { session, mode } if session == "s1" && mode == "auto"))
    );
}

#[test]
fn antigravity_permission_pool_switch_preserves_other_sessions_and_resumes_target() {
    let (mut app, _) = test_panel(0);
    let (old_provider, _old_commands, _) = RecordingProvider::new();
    let (new_provider, new_commands, _) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.backend = Backend::Antigravity;
    panel.connection = Connection::Ready;
    panel.provider = Some(Box::new(old_provider));
    panel.antigravity_skip_permissions = true;

    let mut s1 = Conversation::new(Session {
        id: "s1".into(),
        cwd: PathBuf::from("/workspace"),
        title: "Target".into(),
        model: None,
        effort: None,
        updated_at: None,
    });
    s1.loaded = true;
    s1.older_request = Some(99);
    s1.draft.set_text("target draft");

    let mut s2 = Conversation::new(Session {
        id: "s2".into(),
        cwd: PathBuf::from("/workspace"),
        title: "Other tab".into(),
        model: None,
        effort: None,
        updated_at: None,
    });
    s2.loaded = true;
    s2.older_request = Some(77);
    s2.draft.set_text("keep this draft");
    s2.queue.push_back(QueuedMessage {
        text: "queued follow-up".into(),
        attachments: Vec::new(),
        images: Vec::new(),
    });
    s2.transcript.cards.push_back(crate::app::agent::Card::new(
        TurnKey {
            session: "s2".into(),
            turn: "t-other".into(),
        },
        Item {
            id: "item-1".into(),
            kind: ItemKind::User,
            text: "hello from other tab".into(),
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

    panel.conversations.insert("s1".into(), s1);
    panel.conversations.insert("s2".into(), s2);
    panel.selected = Some("s1".into());
    panel.catalog.history.push(Session {
        id: "s1".into(),
        cwd: PathBuf::from("/workspace"),
        title: "Target".into(),
        model: None,
        effort: None,
        updated_at: None,
    });
    let history_len = panel.catalog.history.len();

    panel.prepare_permission_pool_switch();
    panel.finish_permission_pool_switch(Box::new(new_provider));

    assert!(matches!(panel.connection, Connection::Connecting));
    assert_eq!(panel.catalog.history.len(), history_len);
    let target = panel.conversations.get("s1").unwrap();
    assert!(!target.loaded);
    assert_eq!(target.older_request, None);
    assert_eq!(target.draft.text(), "target draft");

    let other = panel.conversations.get("s2").unwrap();
    assert!(other.loaded);
    assert_eq!(other.older_request, Some(77));
    assert_eq!(other.draft.text(), "keep this draft");
    assert_eq!(other.queue.len(), 1);
    assert_eq!(other.transcript.cards.len(), 1);
    assert_eq!(other.transcript.cards[0].item.text, "hello from other tab");

    // When the new pool process emits Ready, only target session s1 is resumed.
    panel.event(Event::Ready {
        login_required: false,
    });
    assert!(
        new_commands
            .borrow()
            .iter()
            .any(|(_, cmd)| matches!(cmd, Command::Resume(id) if id == "s1"))
    );
    assert!(
        !new_commands
            .borrow()
            .iter()
            .any(|(_, cmd)| matches!(cmd, Command::Resume(id) if id == "s2"))
    );
}

#[test]
fn session_tab_completion_read_lifecycle_preserves_completion() {
    let (mut app, key) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, key.clone()));
    panel.event(Event::TurnEnded(key.clone(), TurnStatus::Completed));
    let backend = panel.backend;
    let done = panel.conversations[&key.session].completed_at.unwrap();
    assert!(!panel.unread_session_tab(backend, &key.session, None, false));
    assert!(panel.unread_session_tab(backend, &key.session, Some(done), false));
    assert!(panel.viewed_tab_completions.is_empty());
    assert!(!panel.unread_session_tab(backend, &key.session, Some(done), true));
    assert!(!panel.unread_session_tab(backend, &key.session, Some(done), false));
    assert_eq!(panel.conversations[&key.session].completed_at, Some(done));

    let newer = done + Duration::from_secs(1);
    panel
        .conversations
        .get_mut(&key.session)
        .unwrap()
        .completed_at = Some(newer);
    assert!(panel.unread_session_tab(backend, &key.session, Some(newer), false));
    assert!(!panel.unread_session_tab(backend, &key.session, Some(newer), true));
    assert!(!panel.unread_session_tab(backend, &key.session, Some(newer), false));
    assert_eq!(panel.conversations[&key.session].completed_at, Some(newer));
    // The same session id from another backend has independent read state.
    assert!(panel.unread_session_tab(Backend::Claude, &key.session, Some(done), false));
    let mut parked = Box::new(Panel::new());
    parked.backend = Backend::Claude;
    panel.parked_backends.insert(Backend::Claude, parked);
    assert!(!panel.unread_session_tab(Backend::Claude, &key.session, Some(done), true));
    // Read state follows its owner when the backend becomes active.
    let mut promoted = panel.parked_backends.remove(&Backend::Claude).unwrap();
    assert!(!promoted.unread_session_tab(Backend::Claude, &key.session, Some(done), false));
}

#[test]
fn background_session_tab_spinner_schedules_redraw() {
    let (mut app, key) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, key));
    panel.selected = None;
    let now = Instant::now();
    assert!(!panel.busy());
    let (wake, redraw) = panel.tick_scrollbars(now, true);
    assert!(redraw);
    assert!(wake.is_some_and(|wake| wake <= now + Duration::from_millis(33)));
    assert_eq!(panel.tick_scrollbars(now, false), (None, false));
}

struct TestDispatchConnectorGuard;

impl TestDispatchConnectorGuard {
    fn install(
        hook: impl FnMut(Backend, &Path, bool) -> std::io::Result<Box<dyn AgentProvider>> + 'static,
    ) -> Self {
        TEST_DISPATCH_CONNECTOR.with(|cell| {
            *cell.borrow_mut() = Some(Box::new(hook));
        });
        Self
    }
}

impl Drop for TestDispatchConnectorGuard {
    fn drop(&mut self) {
        TEST_DISPATCH_CONNECTOR.with(|cell| {
            *cell.borrow_mut() = None;
        });
    }
}

#[test]
fn antigravity_dispatch_isolates_skip_and_non_skip_connections_without_disturbing_manual_session() {
    use std::cell::RefCell;
    use std::rc::Rc;

    struct TestShell;
    impl crate::shell::ShellHost for TestShell {}

    type RecordedCommands = Rc<RefCell<Vec<(u64, winc_agent::Command)>>>;

    let connects: Rc<RefCell<Vec<(Backend, bool, RecordedCommands)>>> =
        Rc::new(RefCell::new(Vec::new()));
    let connects_hook = Rc::clone(&connects);
    let _guard = TestDispatchConnectorGuard::install(move |backend, _worktree, skip| {
        let (provider, commands, _) = RecordingProvider::new();
        connects_hook.borrow_mut().push((backend, skip, commands));
        Ok(Box::new(provider))
    });

    let (mut app, _) = test_panel(0);
    app.shell = Some(Box::new(TestShell));
    app.config.agent_enabled = Some(true);
    let worktree = PathBuf::from("/ag-dispatch-wt");
    let (manual_provider, manual_commands, _) = RecordingProvider::new();
    {
        let panel = app.agent.as_mut().unwrap();
        panel.backend = Backend::Antigravity;
        panel.workspace_root = Some(worktree.clone());
        panel.root = Some(worktree.clone());
        panel.connection = Connection::Ready;
        panel.provider = Some(Box::new(manual_provider));
        panel.provider_skip_permissions = Some(true);
        panel.antigravity_skip_permissions = true;
        panel.conversations.clear();

        let mut manual = Conversation::new(Session {
            id: "ag-manual".into(),
            cwd: worktree.clone(),
            title: "Manual".into(),
            model: None,
            effort: None,
            updated_at: None,
        });
        manual.loaded = true;
        manual.skip_permissions = true;
        manual.running = Some(TurnKey {
            session: "ag-manual".into(),
            turn: "t-manual".into(),
        });
        manual.draft.set_text("manual draft");
        manual.queue.push_back(QueuedMessage {
            text: "manual queued".into(),
            attachments: Vec::new(),
            images: Vec::new(),
        });
        panel.conversations.insert("ag-manual".into(), manual);
        panel.selected = Some("ag-manual".into());
    }

    // 显式 ask / auto 必须走独立非 skip 连接，不能复用当前 skip 连接。
    app.dispatch_shell_session(
        worktree.clone(),
        "antigravity",
        "d-ask".into(),
        "Ask Task".into(),
        "ask brief".into(),
        Vec::new(),
        None,
        None,
        Some("ask".into()),
    );
    app.dispatch_shell_session(
        worktree.clone(),
        "antigravity",
        "d-auto".into(),
        "Auto Task".into(),
        "auto brief".into(),
        Vec::new(),
        None,
        None,
        Some("auto".into()),
    );
    // 默认派工（None）与显式 skip 必须走独立 skip 连接，不能复用非 skip 连接，也不干扰手动会话。
    app.dispatch_shell_session(
        worktree.clone(),
        "antigravity",
        "d-default".into(),
        "Default Task".into(),
        "default brief".into(),
        Vec::new(),
        None,
        None,
        None,
    );
    app.dispatch_shell_session(
        worktree.clone(),
        "antigravity",
        "d-skip".into(),
        "Skip Task".into(),
        "skip brief".into(),
        Vec::new(),
        None,
        None,
        Some("skip".into()),
    );

    // 仅新建了两条隔离连接：一条 non-skip（复用给 ask + auto），一条 skip（复用给 default + skip）。
    assert_eq!(connects.borrow().len(), 2);
    assert_eq!(connects.borrow()[0].0, Backend::Antigravity);
    assert!(!connects.borrow()[0].1);
    assert_eq!(connects.borrow()[1].0, Backend::Antigravity);
    assert!(connects.borrow()[1].1);

    // 手动会话面板与队列完全不受干扰。
    assert!(manual_commands.borrow().is_empty());
    let main_panel = app.agent.as_mut().unwrap();
    assert_eq!(main_panel.selected.as_deref(), Some("ag-manual"));
    assert_eq!(main_panel.provider_skip_permissions, Some(true));
    assert!(main_panel.antigravity_skip_permissions);
    assert!(main_panel.dispatch_queue.is_empty());
    let manual = main_panel.conversations.get("ag-manual").unwrap();
    assert!(manual.running.is_some());
    assert_eq!(manual.draft.text(), "manual draft");
    assert_eq!(manual.queue.len(), 1);
    assert_eq!(main_panel.dispatch_antigravity_panels.len(), 2);

    // 在非 skip 隔离槽位上依次完成 d-ask / d-auto。
    let non_skip_panel = main_panel
        .dispatch_antigravity_panels
        .iter_mut()
        .find(|p| p.provider_skip_permissions == Some(false))
        .expect("non-skip panel");
    non_skip_panel.event(Event::Ready {
        login_required: false,
    });
    let req_ask = non_skip_panel.opening.expect("ask opening").request;
    non_skip_panel.event(Event::SessionOpened(
        req_ask,
        Session {
            id: "ag-d-ask".into(),
            cwd: worktree.clone(),
            title: String::new(),
            model: None,
            effort: None,
            updated_at: None,
        },
        Vec::new(),
        None,
    ));
    let req_auto = non_skip_panel.opening.expect("auto opening").request;
    non_skip_panel.event(Event::SessionOpened(
        req_auto,
        Session {
            id: "ag-d-auto".into(),
            cwd: worktree.clone(),
            title: String::new(),
            model: None,
            effort: None,
            updated_at: None,
        },
        Vec::new(),
        None,
    ));
    assert_eq!(
        non_skip_panel.conversations["ag-d-ask"].permissions,
        PermissionMode::Ask
    );
    assert!(!non_skip_panel.conversations["ag-d-ask"].skip_permissions);
    assert_eq!(
        non_skip_panel.conversations["ag-d-auto"].permissions,
        PermissionMode::AutoReview
    );
    assert!(!non_skip_panel.conversations["ag-d-auto"].skip_permissions);
    assert!(non_skip_panel.dispatch_queue.is_empty());

    // 在 skip 隔离槽位上依次完成 d-default / d-skip。
    let skip_panel = main_panel
        .dispatch_antigravity_panels
        .iter_mut()
        .find(|p| p.provider_skip_permissions == Some(true))
        .expect("skip panel");
    skip_panel.event(Event::Ready {
        login_required: false,
    });
    let req_default = skip_panel.opening.expect("default opening").request;
    skip_panel.event(Event::SessionOpened(
        req_default,
        Session {
            id: "ag-d-default".into(),
            cwd: worktree.clone(),
            title: String::new(),
            model: None,
            effort: None,
            updated_at: None,
        },
        Vec::new(),
        None,
    ));
    let req_skip = skip_panel.opening.expect("skip opening").request;
    skip_panel.event(Event::SessionOpened(
        req_skip,
        Session {
            id: "ag-d-skip".into(),
            cwd: worktree.clone(),
            title: String::new(),
            model: None,
            effort: None,
            updated_at: None,
        },
        Vec::new(),
        None,
    ));
    assert_eq!(
        skip_panel.conversations["ag-d-default"].permissions,
        PermissionMode::FullAccess
    );
    assert!(skip_panel.conversations["ag-d-default"].skip_permissions);
    assert_eq!(
        skip_panel.conversations["ag-d-skip"].permissions,
        PermissionMode::FullAccess
    );
    assert!(skip_panel.conversations["ag-d-skip"].skip_permissions);
    assert!(skip_panel.dispatch_queue.is_empty());

    // 验证 brief 分别发送到对应连接。
    let non_skip_texts: Vec<String> = connects.borrow()[0]
        .2
        .borrow()
        .iter()
        .filter_map(|(_, cmd)| match cmd {
            Command::Send { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(non_skip_texts, vec!["ask brief", "auto brief"]);

    let skip_texts: Vec<String> = connects.borrow()[1]
        .2
        .borrow()
        .iter()
        .filter_map(|(_, cmd)| match cmd {
            Command::Send { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(skip_texts, vec!["default brief", "skip brief"]);

    // 左侧导航摘要包含全部派工会话与手动会话。
    let tabs = app.collect_shell_agent_sessions();
    assert!(tabs.iter().any(|t| t.id == "ag-manual"));
    for did in ["d-ask", "d-auto", "d-default", "d-skip"] {
        assert!(tabs.iter().any(|t| t.dispatch_id.as_deref() == Some(did)));
    }
}

#[test]
fn antigravity_dispatch_checks_actual_provider_mode_not_stale_ui_flag() {
    use std::cell::RefCell;
    use std::rc::Rc;

    struct TestShell;
    impl crate::shell::ShellHost for TestShell {}

    let connects: Rc<RefCell<Vec<(Backend, bool)>>> = Rc::new(RefCell::new(Vec::new()));
    let connects_hook = Rc::clone(&connects);
    let _guard = TestDispatchConnectorGuard::install(move |backend, _worktree, skip| {
        connects_hook.borrow_mut().push((backend, skip));
        Ok(Box::new(RecordingProvider::new().0))
    });

    let (mut app, _) = test_panel(0);
    app.shell = Some(Box::new(TestShell));
    app.config.agent_enabled = Some(true);
    let worktree = PathBuf::from("/ag-stale-flag");
    {
        let panel = app.agent.as_mut().unwrap();
        panel.backend = Backend::Antigravity;
        panel.workspace_root = Some(worktree.clone());
        panel.root = Some(worktree.clone());
        panel.connection = Connection::Ready;
        panel.provider = Some(Box::new(RecordingProvider::new().0));
        // UI 标记为 true，但实际连接模式为 false（非 skip）。
        panel.antigravity_skip_permissions = true;
        panel.provider_skip_permissions = Some(false);
        panel.conversations.clear();
        panel.selected = None;
    }

    // 默认派工需要 skip=true，不能误信 UI 标记复用实际非 skip 连接。
    app.dispatch_shell_session(
        worktree.clone(),
        "antigravity",
        "d-default".into(),
        "Default".into(),
        "run".into(),
        Vec::new(),
        None,
        None,
        None,
    );
    assert_eq!(*connects.borrow(), vec![(Backend::Antigravity, true)]);
    assert!(app.agent.as_ref().unwrap().dispatch_queue.is_empty());

    // 实际连接模式未知（None）时，即使 UI 标记为 true 也必须隔离重连，不能复用。
    {
        let panel = app.agent.as_mut().unwrap();
        panel.provider_skip_permissions = None;
        panel.antigravity_skip_permissions = true;
        panel.dispatch_antigravity_panels.clear();
    }
    connects.borrow_mut().clear();

    app.dispatch_shell_session(
        worktree.clone(),
        "antigravity",
        "d-unknown-ask".into(),
        "Ask".into(),
        "ask".into(),
        Vec::new(),
        None,
        None,
        Some("ask".into()),
    );
    app.dispatch_shell_session(
        worktree,
        "antigravity",
        "d-unknown-skip".into(),
        "Skip".into(),
        "skip".into(),
        Vec::new(),
        None,
        None,
        Some("skip".into()),
    );
    assert_eq!(
        *connects.borrow(),
        vec![(Backend::Antigravity, false), (Backend::Antigravity, true)]
    );
    assert!(app.agent.as_ref().unwrap().dispatch_queue.is_empty());
}

#[test]
fn antigravity_dispatch_fail_closed_on_connect_error_and_invalid_permissions() {
    use std::cell::RefCell;
    use std::rc::Rc;

    struct TestShell;
    impl crate::shell::ShellHost for TestShell {}

    let fail_kind: Rc<RefCell<Option<std::io::ErrorKind>>> = Rc::new(RefCell::new(None));
    let fail_kind_hook = Rc::clone(&fail_kind);
    let connect_calls: Rc<RefCell<Vec<bool>>> = Rc::new(RefCell::new(Vec::new()));
    let connect_calls_hook = Rc::clone(&connect_calls);
    let _guard = TestDispatchConnectorGuard::install(move |_backend, _worktree, skip| {
        connect_calls_hook.borrow_mut().push(skip);
        if let Some(kind) = *fail_kind_hook.borrow() {
            return Err(std::io::Error::new(kind, "connect failed"));
        }
        Ok(Box::new(RecordingProvider::new().0))
    });

    let (mut app, _) = test_panel(0);
    app.shell = Some(Box::new(TestShell));
    app.config.agent_enabled = Some(true);
    let worktree = PathBuf::from("/ag-fail-closed");
    let (manual_provider, manual_commands, _) = RecordingProvider::new();
    {
        let panel = app.agent.as_mut().unwrap();
        panel.backend = Backend::Antigravity;
        panel.workspace_root = Some(worktree.clone());
        panel.root = Some(worktree.clone());
        panel.connection = Connection::Ready;
        panel.provider = Some(Box::new(manual_provider));
        panel.provider_skip_permissions = Some(true);
        panel.antigravity_skip_permissions = true;
        panel.conversations.clear();
        let mut manual = Conversation::new(Session {
            id: "ag-manual".into(),
            cwd: worktree.clone(),
            title: "Manual".into(),
            model: None,
            effort: None,
            updated_at: None,
        });
        manual.skip_permissions = true;
        manual.draft.set_text("keep");
        panel.conversations.insert("ag-manual".into(), manual);
        panel.selected = Some("ag-manual".into());
    }

    // 非法权限字符串直接安全拒绝，不发起连接、不入队。
    app.dispatch_shell_session(
        worktree.clone(),
        "antigravity",
        "d-bad".into(),
        "Bad".into(),
        "bad".into(),
        Vec::new(),
        None,
        None,
        Some("bogus".into()),
    );
    assert!(connect_calls.borrow().is_empty());

    // 连接失败（NotFound）时安全拒绝，不得降级到已有 skip 连接，也不得卡在队列里。
    *fail_kind.borrow_mut() = Some(std::io::ErrorKind::NotFound);
    app.dispatch_shell_session(
        worktree.clone(),
        "antigravity",
        "d-not-found".into(),
        "NotFound".into(),
        "ask".into(),
        Vec::new(),
        None,
        None,
        Some("ask".into()),
    );

    // 一般启动失败也安全拒绝。
    *fail_kind.borrow_mut() = Some(std::io::ErrorKind::Other);
    app.dispatch_shell_session(
        worktree.clone(),
        "antigravity",
        "d-other-err".into(),
        "OtherErr".into(),
        "auto".into(),
        Vec::new(),
        None,
        None,
        Some("auto".into()),
    );

    assert_eq!(*connect_calls.borrow(), vec![false, false]);
    assert!(manual_commands.borrow().is_empty());
    let tabs = app.collect_shell_agent_sessions();
    let bad = tabs
        .iter()
        .find(|t| t.dispatch_id.as_deref() == Some("d-bad"))
        .expect("bad dispatch failed tab");
    assert!(bad.failed && !bad.running);
    assert_eq!(bad.error_code.as_deref(), Some("rejected"));

    let nf = tabs
        .iter()
        .find(|t| t.dispatch_id.as_deref() == Some("d-not-found"))
        .expect("not found dispatch failed tab");
    assert!(nf.failed && !nf.running);
    assert_eq!(nf.error_code.as_deref(), Some("executable_not_found"));

    let oe = tabs
        .iter()
        .find(|t| t.dispatch_id.as_deref() == Some("d-other-err"))
        .expect("other err dispatch failed tab");
    assert!(oe.failed && !oe.running);
    assert_eq!(oe.error_code.as_deref(), Some("failed"));

    // 失败占位可被外壳关闭清理，且不干扰后续成功派工。
    app.close_shell_session(
        worktree.clone(),
        None,
        "antigravity",
        "__pending__:antigravity:dispatch:d-bad",
    );
    assert!(
        !app.collect_shell_agent_sessions()
            .iter()
            .any(|t| t.dispatch_id.as_deref() == Some("d-bad"))
    );

    *fail_kind.borrow_mut() = None;
    app.dispatch_shell_session(
        worktree,
        "antigravity",
        "d-ok".into(),
        "Ok".into(),
        "ask ok".into(),
        Vec::new(),
        None,
        None,
        Some("ask".into()),
    );
    let ok_panel = app
        .agent
        .as_ref()
        .unwrap()
        .dispatch_antigravity_panels
        .iter()
        .find(|p| p.provider_skip_permissions == Some(false))
        .expect("connected non-skip panel");
    assert_eq!(ok_panel.dispatch_queue.len(), 1);
    assert_eq!(ok_panel.dispatch_queue[0].dispatch_id, "d-ok");
    assert_eq!(
        app.agent.as_ref().unwrap().conversations["ag-manual"]
            .draft
            .text(),
        "keep"
    );
}

#[test]
fn antigravity_dispatch_queue_rejects_mismatched_mode_on_ready_and_session_opened() {
    let (mut app, _) = test_panel(0);
    let (provider, commands, _) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.backend = Backend::Antigravity;
    panel.conversations.clear();
    panel.selected = None;
    panel.provider = Some(Box::new(provider));
    panel.provider_skip_permissions = Some(true);
    panel.antigravity_skip_permissions = true;
    panel.connection = Connection::Connecting;
    panel.dispatch_queue.push_back(PendingDispatch {
        dispatch_id: "d-mismatch".into(),
        title: "Mismatch".into(),
        brief: "must not send".into(),
        model: None,
        effort: None,
        permissions: Some(PermissionMode::Ask),
        skip_permissions: Some(false),
    });
    panel.dispatch_queue.push_back(PendingDispatch {
        dispatch_id: "d-match".into(),
        title: "Match".into(),
        brief: "ok to send".into(),
        model: None,
        effort: None,
        permissions: Some(PermissionMode::FullAccess),
        skip_permissions: Some(true),
    });

    panel.event(Event::Ready {
        login_required: false,
    });
    assert!(
        panel
            .failed_dispatches
            .iter()
            .any(|d| d.dispatch_id == "d-mismatch" && d.error_code == "rejected")
    );
    assert_eq!(
        commands
            .borrow()
            .iter()
            .filter(|(_, cmd)| matches!(cmd, Command::NewSession))
            .count(),
        1
    );

    // 模拟 SessionOpened 返回前连接模式被外部改变，必须安全拒绝且绝不发送 brief。
    let req_id = panel.opening.expect("match opening").request;
    panel.provider_skip_permissions = Some(false);
    panel.event(Event::SessionOpened(
        req_id,
        Session {
            id: "ag-wrong-mode".into(),
            cwd: PathBuf::from("/workspace"),
            title: String::new(),
            model: None,
            effort: None,
            updated_at: None,
        },
        Vec::new(),
        None,
    ));
    assert!(!panel.conversations.contains_key("ag-wrong-mode"));
    assert!(
        panel
            .failed_dispatches
            .iter()
            .any(|d| d.dispatch_id == "d-match" && d.error_code == "rejected")
    );
    assert!(
        !commands
            .borrow()
            .iter()
            .any(|(_, cmd)| matches!(cmd, Command::Send { .. }))
    );
}

#[test]
fn antigravity_dispatch_panel_switch_preserves_manual_and_dispatch_providers() {
    struct TestShell;
    impl crate::shell::ShellHost for TestShell {}

    let (mut app, _) = test_panel(0);
    app.shell = Some(Box::new(TestShell));
    app.config.agent_enabled = Some(true);
    let worktree = PathBuf::from("/ag-switch-wt");
    {
        let panel = app.agent.as_mut().unwrap();
        panel.backend = Backend::Antigravity;
        panel.workspace_root = Some(worktree.clone());
        panel.root = Some(worktree.clone());
        panel.connection = Connection::Ready;
        panel.provider = Some(Box::new(RecordingProvider::new().0));
        panel.provider_skip_permissions = Some(false);
        panel.antigravity_skip_permissions = false;
        panel.conversations.clear();
        let mut manual = Conversation::new(Session {
            id: "ag-manual".into(),
            cwd: worktree.clone(),
            title: "Manual".into(),
            model: None,
            effort: None,
            updated_at: None,
        });
        manual.skip_permissions = false;
        manual.draft.set_text("manual draft");
        panel.conversations.insert("ag-manual".into(), manual);
        panel.selected = Some("ag-manual".into());

        let mut dispatch_panel = Box::new(Panel::new());
        dispatch_panel.backend = Backend::Antigravity;
        dispatch_panel.root = Some(worktree.clone());
        dispatch_panel.workspace_root = Some(worktree.clone());
        dispatch_panel.connection = Connection::Ready;
        dispatch_panel.provider = Some(Box::new(RecordingProvider::new().0));
        dispatch_panel.provider_skip_permissions = Some(true);
        dispatch_panel.antigravity_skip_permissions = true;
        let mut d_conv = Conversation::new(Session {
            id: "ag-d1".into(),
            cwd: worktree.clone(),
            title: "Dispatch".into(),
            model: None,
            effort: None,
            updated_at: None,
        });
        d_conv.dispatch_id = Some("d-1".into());
        d_conv.skip_permissions = true;
        d_conv.running = Some(TurnKey {
            session: "ag-d1".into(),
            turn: "t-1".into(),
        });
        dispatch_panel.conversations.insert("ag-d1".into(), d_conv);
        panel.dispatch_antigravity_panels.push(dispatch_panel);
    }

    assert!(app.agent_busy_on_quit());

    app.open_shell_session(worktree.clone(), None, "antigravity", "ag-d1".into());
    {
        let panel = app.agent.as_ref().unwrap();
        assert_eq!(panel.selected.as_deref(), Some("ag-d1"));
        assert_eq!(panel.provider_skip_permissions, Some(true));
        assert!(panel.dispatch_antigravity_panels.iter().any(|p| {
            p.provider_skip_permissions == Some(false) && p.conversations.contains_key("ag-manual")
        }));
    }

    app.open_shell_session(worktree, None, "antigravity", "ag-manual".into());
    let panel = app.agent.as_ref().unwrap();
    assert_eq!(panel.selected.as_deref(), Some("ag-manual"));
    assert_eq!(panel.provider_skip_permissions, Some(false));
    assert_eq!(
        panel.conversations["ag-manual"].draft.text(),
        "manual draft"
    );
    assert!(panel.dispatch_antigravity_panels.iter().any(|p| {
        p.provider_skip_permissions == Some(true) && p.conversations.contains_key("ag-d1")
    }));
}

#[test]
fn antigravity_dispatch_request_failed_marks_dispatch_failed_and_advances_queue() {
    let (mut app, _) = test_panel(0);
    let (provider, commands, _) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.backend = Backend::Antigravity;
    panel.conversations.clear();
    panel.selected = None;
    panel.provider = Some(Box::new(provider));
    panel.provider_skip_permissions = Some(true);
    panel.antigravity_skip_permissions = true;
    panel.connection = Connection::Ready;
    panel.dispatch_queue.push_back(PendingDispatch {
        dispatch_id: "d-1".into(),
        title: "First".into(),
        brief: "first".into(),
        model: None,
        effort: None,
        permissions: Some(PermissionMode::FullAccess),
        skip_permissions: Some(true),
    });
    panel.dispatch_queue.push_back(PendingDispatch {
        dispatch_id: "d-2".into(),
        title: "Second".into(),
        brief: "second".into(),
        model: None,
        effort: None,
        permissions: Some(PermissionMode::FullAccess),
        skip_permissions: Some(true),
    });

    panel.start_next_dispatch();
    let first_req = panel.opening.expect("first opening").request;
    panel.event(Event::RequestFailed(first_req, Failure::ExecutableNotFound));

    assert!(panel.failed_dispatches.iter().any(|d| {
        d.dispatch_id == "d-1" && d.error_code == "executable_not_found"
    }));
    assert_eq!(panel.dispatch_queue.len(), 1);
    assert_eq!(panel.dispatch_queue[0].dispatch_id, "d-2");
    assert!(panel.opening.is_some());
    assert_eq!(
        commands
            .borrow()
            .iter()
            .filter(|(_, cmd)| matches!(cmd, Command::NewSession))
            .count(),
        2
    );
}

#[test]
fn codex_dispatch_never_sets_skip_permissions_flag_on_connect() {
    use std::cell::RefCell;
    use std::rc::Rc;

    struct TestShell;
    impl crate::shell::ShellHost for TestShell {}

    let seen: Rc<RefCell<Vec<(Backend, bool)>>> = Rc::new(RefCell::new(Vec::new()));
    let seen_hook = Rc::clone(&seen);
    let _guard = TestDispatchConnectorGuard::install(move |backend, _worktree, skip| {
        seen_hook.borrow_mut().push((backend, skip));
        Ok(Box::new(RecordingProvider::new().0))
    });

    let (mut app, _) = test_panel(0);
    app.shell = Some(Box::new(TestShell));
    app.config.agent_enabled = Some(true);
    let worktree = PathBuf::from("/codex-no-skip");
    {
        let panel = app.agent.as_mut().unwrap();
        panel.backend = Backend::Codex;
        panel.workspace_root = Some(worktree.clone());
        panel.root = Some(worktree.clone());
        panel.provider = None;
        panel.provider_skip_permissions = None;
        panel.connection = Connection::Unavailable;
        panel.conversations.clear();
        panel.selected = None;
    }

    app.dispatch_shell_session(
        worktree,
        "codex",
        "d-codex".into(),
        "Codex".into(),
        "run".into(),
        Vec::new(),
        None,
        None,
        Some("skip".into()),
    );
    assert_eq!(*seen.borrow(), vec![(Backend::Codex, false)]);
}

#[test]
fn proxy_status_changed_updates_error_while_unavailable_and_reconnects_when_ready() {
    struct ResetProxyGuard;
    impl Drop for ResetProxyGuard {
        fn drop(&mut self) {
            winc_editor::proxy::configure(&winc_config::Config::default());
        }
    }
    let _reset = ResetProxyGuard;

    let (mut app, _) = test_panel(0);
    let mut parked = Box::new(Panel::new());
    parked.backend = Backend::Claude;
    parked.provider = None;
    parked.waiting_for_proxy = true;
    parked.history_probe_failed = true;
    parked.error = Some("SSH proxy connecting on 127.0.0.1:52719".to_owned());

    let mut peer = Box::new(Panel::new());
    peer.backend = Backend::Codex;
    peer.shown = false;
    peer.provider = None;
    peer.waiting_for_proxy = true;
    peer.error = Some("SSH proxy connecting on 127.0.0.1:52719".to_owned());
    app.agent_split.peer = Some(peer);

    {
        let panel = app.agent.as_mut().unwrap();
        panel.provider = None;
        panel.shown = true;
        panel.waiting_for_proxy = true;
        panel.error = Some("SSH proxy connecting on 127.0.0.1:52719".to_owned());
        panel.parked_backends.insert(Backend::Claude, parked);
    }

    let mut unavailable_cfg = winc_config::Config::default();
    unavailable_cfg.network_ssh_proxy.enabled = Some(true);
    unavailable_cfg.network_ssh_proxy.host = None;
    winc_editor::proxy::configure(&unavailable_cfg);

    app.on_proxy_status_changed();
    {
        let panel = app.agent.as_ref().unwrap();
        assert!(panel.waiting_for_proxy);
        assert_eq!(
            panel.error.as_deref(),
            Some("SSH proxy enabled but network.sshProxy.host is empty")
        );
        let parked = panel.parked_backends.get(&Backend::Claude).unwrap();
        assert!(parked.waiting_for_proxy);
        assert_eq!(
            parked.error.as_deref(),
            Some("SSH proxy enabled but network.sshProxy.host is empty")
        );
        let peer = app.agent_split.peer.as_ref().unwrap();
        assert!(peer.waiting_for_proxy);
        assert_eq!(
            peer.error.as_deref(),
            Some("SSH proxy enabled but network.sshProxy.host is empty")
        );
    }

    // 代理恢复可用后应自动清除等待状态并重新触发连接（此处无 event loop proxy，不会拉起外部 CLI）。
    winc_editor::proxy::configure(&winc_config::Config::default());
    app.on_proxy_status_changed();

    let panel = app.agent.as_ref().unwrap();
    assert!(!panel.waiting_for_proxy);
    assert!(panel.error.is_none());
    let parked = panel.parked_backends.get(&Backend::Claude).unwrap();
    assert!(!parked.waiting_for_proxy);
    assert!(!parked.history_probe_failed);
    assert!(parked.error.is_none());
    let peer = app.agent_split.peer.as_ref().unwrap();
    assert!(!peer.waiting_for_proxy);
    assert!(peer.error.is_none());
}

#[test]
fn quiet_turn_labels_do_not_force_stop_or_change_timeout() {
    let (mut app, turn) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn));
    let start = panel.current().unwrap().last_activity.unwrap();
    assert_eq!(
        panel.progress_label(start + Duration::from_secs(15)),
        t!("agent-health-wait")
    );
    assert_eq!(
        panel.progress_label(start + Duration::from_secs(30)),
        t!("agent-health-check")
    );
    assert_eq!(
        panel.progress_label(start + Duration::from_secs(60)),
        t!("agent-health-quiet")
    );
    assert!(panel.busy());
    assert_eq!(
        panel.stall_state(start + Duration::from_secs(60), None),
        None
    );
}

#[test]
fn cli_health_reports_login_and_proxy_wait_without_exposing_errors() {
    let (mut app, _) = test_panel(0);
    for backend in Backend::ALL {
        let panel = app.agent.as_mut().unwrap();
        panel.backend = backend;
        panel.connection = Connection::Login;
        panel.waiting_for_proxy = false;
        panel.error = Some("private diagnostic".into());
        assert_eq!(app.cli_health(backend), t!("agent-health-auth"));
        app.agent.as_mut().unwrap().waiting_for_proxy = true;
        assert_eq!(app.cli_health(backend), t!("agent-health-offline"));
        let panel = app.agent.as_mut().unwrap();
        panel.waiting_for_proxy = false;
        panel.connection = Connection::Unavailable;
        assert_eq!(app.cli_health(backend), t!("agent-health-error"));
    }
}

#[test]
fn health_panel_drafts_only_in_idle_empty_chat() {
    use crate::app::input::context_menu::{MenuCommand, MenuEntry, MenuTarget};
    struct TestShell;
    impl crate::shell::ShellHost for TestShell {}
    let (mut app, turn) = test_panel(0);
    app.shell = Some(Box::new(TestShell));
    let (provider, commands, _) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.provider = Some(Box::new(provider));
    panel.shown = true;
    app.open_context_menu(MenuTarget::ProxyStatus, (32.0, 400.0));
    let entries = &app.overlays.context_menu.as_ref().unwrap().entries;
    for backend in Backend::ALL {
        assert!(entries.iter().any(|e| matches!(e, MenuEntry::Header(row) if row.starts_with(backend.name()))));
    }
    assert!(entries.iter().any(|e| matches!(e, MenuEntry::Item(MenuCommand::PrepareCliTest, true))));
    app.run_menu_command(MenuCommand::PrepareCliTest);
    assert_eq!(app.agent.as_ref().unwrap().field.text(), t!("agent-health-prompt"));
    assert!(commands.borrow().is_empty());
    app.agent.as_mut().unwrap().field.set_text("draft");
    app.prepare_cli_test();
    assert_eq!(app.agent.as_ref().unwrap().field.text(), "draft");
    let panel = app.agent.as_mut().unwrap();
    panel.field.set_text("");
    panel.event(Event::TurnStarted(None, turn));
    assert!(!app.can_prepare_cli_test());
}
