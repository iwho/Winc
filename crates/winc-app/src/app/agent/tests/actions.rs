use super::*;

#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "unit test creates a temporary local git repo and verifies files on disk"
)]
fn p0_revert_checkpoints_and_turn_file_actions() {
    let base = test_temp_dir("agent-p0-revert");
    let repo = base.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let run_git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .output()
    };
    let Ok(init) = run_git(&["init", "-b", "main"]) else {
        let _ = std::fs::remove_dir_all(&base);
        return;
    };
    if !init.status.success() {
        let _ = std::fs::remove_dir_all(&base);
        return;
    }
    let _ = run_git(&["config", "user.email", "test@example.com"]);
    let _ = run_git(&["config", "user.name", "Test"]);
    std::fs::write(repo.join("a.txt"), "v0\n").unwrap();
    let _ = run_git(&["add", "a.txt"]);
    let commit = run_git(&["commit", "-m", "initial"]).unwrap();
    assert!(commit.status.success());

    // Pre-turn uncommitted edit on disk before Turn 1 starts.
    std::fs::write(repo.join("a.txt"), "dirty\n").unwrap();

    let mut app = app_in_dir(&repo);
    app.trash = |path| std::fs::remove_file(path);
    app.toggle_agent();
    let (provider, _, events) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.provider = Some(Box::new(provider));
    panel.width = 560.0;
    panel.connection = Connection::Ready;
    panel.opening = Some(Opening {
        request: 1,
        send: false,
        is_new: true,
    });
    panel.event(Event::SessionOpened(
        1,
        Session {
            id: "s1".into(),
            cwd: repo.clone(),
            title: "Revert test".into(),
            model: None,
            effort: None,
            updated_at: None,
        },
        Vec::new(),
        None,
    ));
    let root = app.agent.as_ref().unwrap().root.clone().unwrap();

    // Turn 1: captures "dirty\n", writes "t1\n" and creates "new.txt".
    let turn1 = TurnKey {
        session: "s1".into(),
        turn: "t1".into(),
    };
    events
        .borrow_mut()
        .push(Event::TurnStarted(None, turn1.clone()));
    app.poll_agent();
    assert_eq!(
        app.agent
            .as_ref()
            .unwrap()
            .current()
            .unwrap()
            .turn_checkpoints
            .get(&turn1)
            .and_then(|cp| cp.dirty_files.get(&root.join("a.txt")))
            .cloned(),
        Some(Some(b"dirty\n".to_vec()))
    );

    std::fs::write(root.join("a.txt"), "t1\n").unwrap();
    std::fs::write(root.join("new.txt"), "created\n").unwrap();
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::Item(
        turn1.clone(),
        Item {
            id: "fc1".into(),
            kind: ItemKind::FileChange,
            text: String::new(),
            output: String::new(),
            status: "completed".into(),
            files: vec![PathBuf::from("a.txt"), PathBuf::from("new.txt")],
            file_stats: Vec::new(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
        },
        true,
    ));
    panel.event(Event::Item(
        turn1.clone(),
        Item {
            id: "m1".into(),
            kind: ItemKind::Message,
            text: "done 1".into(),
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
    panel.event(Event::TurnEnded(turn1.clone(), TurnStatus::Completed));

    // Turn 2: captures "t1\n" and "created\n", overwrites "a.txt" -> "t2\n".
    let turn2 = TurnKey {
        session: "s1".into(),
        turn: "t2".into(),
    };
    events
        .borrow_mut()
        .push(Event::TurnStarted(None, turn2.clone()));
    app.poll_agent();
    let cp2 = app
        .agent
        .as_ref()
        .unwrap()
        .current()
        .unwrap()
        .turn_checkpoints
        .get(&turn2)
        .unwrap();
    assert_eq!(
        cp2.dirty_files.get(&root.join("a.txt")),
        Some(&Some(b"t1\n".to_vec()))
    );
    assert_eq!(
        cp2.dirty_files.get(&root.join("new.txt")),
        Some(&Some(b"created\n".to_vec()))
    );

    std::fs::write(root.join("a.txt"), "t2\n").unwrap();
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::Item(
        turn2.clone(),
        Item {
            id: "fc2".into(),
            kind: ItemKind::FileChange,
            text: String::new(),
            output: String::new(),
            status: "completed".into(),
            files: vec![PathBuf::from("a.txt")],
            file_stats: Vec::new(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
        },
        true,
    ));
    panel.event(Event::Item(
        turn2.clone(),
        Item {
            id: "m2".into(),
            kind: ItemKind::Message,
            text: "done 2".into(),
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
    panel.event(Event::TurnEnded(turn2.clone(), TurnStatus::Completed));

    // Revert actions live only in the Changes tab.
    app.agent.as_mut().unwrap().show_tab(Tab::Changes);
    paint(&mut app);
    let hits = &app.agent.as_ref().unwrap().hits;
    assert!(hits.iter().any(|(_, h)| matches!(h, Hit::RevertAll)));
    assert!(
        hits.iter()
            .any(|(_, h)| matches!(h, Hit::RevertFile(p) if p == &root.join("a.txt")))
    );

    // Chat history never exposes a direct revert action.
    app.agent.as_mut().unwrap().show_tab(Tab::Chat);
    paint(&mut app);
    let hits = &app.agent.as_ref().unwrap().hits;
    assert!(
        hits.iter()
            .all(|(_, hit)| !matches!(hit, Hit::RevertAll | Hit::RevertFile(_)))
    );

    // Revert all from the Changes tab keeps a Git stash recovery point.
    app.agent.as_mut().unwrap().show_tab(Tab::Changes);
    click_hit(&mut app, |h| matches!(h, Hit::RevertAll));
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "t1\n");
    assert_eq!(
        std::fs::read_to_string(root.join("new.txt")).unwrap(),
        "created\n"
    );
    let stashes = std::process::Command::new("git")
        .args(["-C", repo.to_str().unwrap(), "stash", "list"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&stashes.stdout).contains("winc-agent-revert-"),
        "revert must leave a recoverable Git stash"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "unit test creates a temporary local git marker"
)]
fn p0_plan_mode_and_review_flows() {
    let base = test_temp_dir("agent-p0-plan-review");
    std::fs::create_dir_all(base.join(".git")).unwrap();
    std::fs::write(base.join(".git/HEAD"), b"ref: refs/heads/main\n").unwrap();
    let mut app = app_in_dir(&base);
    app.toggle_agent();
    let (provider, commands, _) = RecordingProvider::new();
    {
        let panel = app.agent.as_mut().unwrap();
        panel.provider = Some(Box::new(provider));
        panel.width = 560.0;
        panel.connection = Connection::Ready;
        panel.capabilities = winc_agent::Capabilities {
            plan_mode: true,
            review: true,
            ..Default::default()
        };
        panel.opening = Some(Opening {
            request: 1,
            send: false,
            is_new: true,
        });
        panel.event(Event::SessionOpened(
            1,
            Session {
                id: "s1".into(),
                cwd: base.clone(),
                title: String::new(),
                model: None,
                effort: None,
                updated_at: None,
            },
            Vec::new(),
            None,
        ));
    }
    app.git.root = app.agent.as_ref().unwrap().git_repo.clone();
    app.git.branches = std::sync::Arc::new(vec![
        winc_editor::git::Branch {
            name: "feature".into(),
            remote: false,
            current: true,
            upstream: None,
            gone: false,
            oid: String::new(),
            time: 0,
            local: String::new(),
            ahead: 0,
            behind: 0,
        },
        winc_editor::git::Branch {
            name: "main".into(),
            remote: false,
            current: false,
            upstream: None,
            gone: false,
            oid: String::new(),
            time: 0,
            local: String::new(),
            ahead: 0,
            behind: 0,
        },
    ]);

    paint(&mut app);
    assert!(
        !app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::StartReview(_)))
    );

    // Plan mode remains available through the slash command.
    app.agent.as_mut().unwrap().field.set_text("/plan");
    app.agent_send();
    assert!(app.agent.as_ref().unwrap().plan_mode());
    assert!(app.agent.as_ref().unwrap().default_plan_mode);

    app.agent.as_mut().unwrap().field.set_text("design api");
    app.agent_send();
    let send_req_1 = commands
        .borrow()
        .iter()
        .rev()
        .find_map(|(id, cmd)| {
            matches!(
                cmd,
                Command::Send { session, text, plan_mode: true, .. }
                    if session == "s1" && text == "design api"
            )
            .then_some(*id)
        })
        .expect("expected Send with plan_mode: true");
    let turn_s1 = TurnKey {
        session: "s1".into(),
        turn: "t1".into(),
    };
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnStarted(Some(send_req_1), turn_s1.clone()));
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnEnded(turn_s1, TurnStatus::Completed));

    // New session inherits default_plan_mode == true.
    app.agent.as_mut().unwrap().new_conversation(false);
    let new_req = commands
        .borrow()
        .iter()
        .rev()
        .find_map(|(id, cmd)| matches!(cmd, Command::NewSession).then_some(*id))
        .expect("expected NewSession");
    app.agent.as_mut().unwrap().event(Event::SessionOpened(
        new_req,
        Session {
            id: "s2".into(),
            cwd: base.clone(),
            title: String::new(),
            model: None,
            effort: None,
            updated_at: None,
        },
        Vec::new(),
        None,
    ));
    assert!(app.agent.as_ref().unwrap().plan_mode());

    // `/plan` toggles off, `/plan <prompt>` enables plan mode and submits prompt.
    app.agent.as_mut().unwrap().field.set_text("/plan");
    app.agent_send();
    assert!(!app.agent.as_ref().unwrap().plan_mode());

    app.agent
        .as_mut()
        .unwrap()
        .field
        .set_text("/plan outline steps");
    app.agent_send();
    assert!(app.agent.as_ref().unwrap().plan_mode());
    let send_req_2 = commands
        .borrow()
        .iter()
        .rev()
        .find_map(|(id, cmd)| {
            matches!(
                cmd,
                Command::Send { session, text, plan_mode: true, .. }
                    if session == "s2" && text == "outline steps"
            )
            .then_some(*id)
        })
        .expect("expected `/plan outline steps` submission");
    let turn_s2 = TurnKey {
        session: "s2".into(),
        turn: "t2".into(),
    };
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnStarted(Some(send_req_2), turn_s2.clone()));
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnEnded(turn_s2.clone(), TurnStatus::Completed));

    // Review targets remain available through the slash command.
    app.agent
        .as_mut()
        .unwrap()
        .field
        .set_text("/review base main");
    app.agent_send();
    assert!(commands.borrow().iter().any(|(_, cmd)| matches!(
        cmd,
        Command::Review { session, target }
            if session == "s2"
                && target == &winc_agent::ReviewTarget::BaseBranch("main".into())
    )));

    app.agent
        .as_mut()
        .unwrap()
        .field
        .set_text("/review check edge cases");
    app.agent_send();
    assert!(commands.borrow().iter().any(|(_, cmd)| matches!(
        cmd,
        Command::Review { session, target }
            if session == "s2"
                && target == &winc_agent::ReviewTarget::Custom("check edge cases".into())
    )));

    app.agent.as_mut().unwrap().event(Event::Item(
        turn_s2,
        Item {
            id: "rev-2".into(),
            kind: ItemKind::Message,
            text: "Review ok".into(),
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
    assert!(
        app.agent
            .as_mut()
            .unwrap()
            .transcript()
            .unwrap()
            .cards
            .iter()
            .any(|card| card.item.text == "Review ok")
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn automatic_compaction_waits_for_codex_turn_then_sends_the_draft_once() {
    let (mut app, previous) = test_panel(0);
    let (provider, commands, _) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.provider = Some(Box::new(provider));
    panel.capabilities.compact = true;
    panel.workspace_prompt_required = false;
    panel.field.set_text("next task");
    panel.event(Event::Tokens(previous, 600_000, 90_001, Some(100_000)));
    panel.send();
    panel.send();

    let compact_id = commands.borrow()[0].0;
    assert!(
        matches!(&commands.borrow()[..], [(_, Command::Compact(session))] if session == "sample")
    );
    assert_eq!(panel.field.text(), "next task");
    panel.event(Event::Acknowledged(compact_id));
    assert!(panel.compacting());
    assert_eq!(commands.borrow().len(), 1);

    let compact = TurnKey {
        session: "sample".into(),
        turn: "compact".into(),
    };
    panel.event(Event::TurnStarted(None, compact.clone()));
    assert_eq!(commands.borrow().len(), 1);
    panel.event(Event::TurnEnded(compact.clone(), TurnStatus::Completed));
    panel.event(Event::TurnEnded(compact, TurnStatus::Completed));
    assert!(!panel.compacting());
    assert!(
        matches!(&commands.borrow()[..], [_, (_, Command::Send { text, .. })] if text == "next task")
    );
}

#[test]
fn automatic_compaction_retries_an_acp_queue_item_only_on_explicit_send() {
    let (mut app, previous) = test_panel(0);
    let (provider, commands, events) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.backend = Backend::OpenCode;
    panel.provider = Some(Box::new(provider));
    panel.event(Event::SessionCommands(
        previous.session.clone(),
        vec![SlashCommand {
            name: "compact".into(),
            description: String::new(),
            input_hint: None,
        }],
    ));
    panel.event(Event::Tokens(
        previous.clone(),
        900_000,
        400_001,
        Some(1_000_000),
    ));
    panel.field.set_text("queued task");
    panel.enqueue();
    panel.field.set_text("unrelated draft");

    events
        .borrow_mut()
        .push(Event::TurnEnded(previous.clone(), TurnStatus::Completed));
    app.poll_agent();
    let compact_id = commands.borrow()[0].0;
    assert!(
        matches!(&commands.borrow()[..], [(_, Command::Send { text, .. })] if text == "/compact")
    );
    let compact = TurnKey {
        session: previous.session.clone(),
        turn: compact_id.to_string(),
    };
    events.borrow_mut().extend([
        Event::TurnStarted(Some(compact_id), compact.clone()),
        Event::TurnEnded(compact, TurnStatus::Failed),
    ]);
    app.poll_agent();
    let panel = app.agent.as_mut().unwrap();
    assert_eq!(commands.borrow().len(), 1);
    assert_eq!(panel.queued().next().unwrap().text, "queued task");
    assert_eq!(panel.field.text(), "unrelated draft");

    panel.send_queued(&previous.session, 0, true);
    let compact_id = commands.borrow()[1].0;
    let compact = TurnKey {
        session: previous.session,
        turn: compact_id.to_string(),
    };
    events.borrow_mut().extend([
        Event::TurnStarted(Some(compact_id), compact.clone()),
        Event::TurnEnded(compact, TurnStatus::Completed),
    ]);
    app.poll_agent();
    assert!(
        matches!(&commands.borrow()[..], [_, _, (_, Command::Send { text, .. })] if text == "queued task")
    );
    assert_eq!(app.agent.as_ref().unwrap().field.text(), "unrelated draft");
}

#[test]
fn automatic_compaction_uses_current_usage_and_requires_backend_support() {
    for (supported, used) in [(true, 0), (true, 400_000), (false, 500_000)] {
        let (mut app, turn) = test_panel(0);
        let (provider, commands, _) = RecordingProvider::new();
        let panel = app.agent.as_mut().unwrap();
        panel.provider = Some(Box::new(provider));
        panel.capabilities.compact = supported;
        panel.workspace_prompt_required = false;
        panel.event(Event::Tokens(turn, 1_000_000, used, Some(1_000_000)));
        panel
            .field
            .set_text("\n  send directly\n\n  keep this indentation\n \t");
        panel.send();
        assert!(
            matches!(&commands.borrow()[..], [(_, Command::Send { text, .. })] if text == "send directly\n\n  keep this indentation")
        );
    }
}

#[test]
fn p0_compact_button_slash_guard_and_card() {
    let (mut app, turn) = test_panel(0);
    let (provider, commands, _) = RecordingProvider::new();
    {
        let panel = app.agent.as_mut().unwrap();
        panel.provider = Some(Box::new(provider));
        panel.width = 560.0;
        panel.capabilities.compact = true;
        panel.connection = Connection::Ready;
        panel.event(Event::Tokens(turn.clone(), 30_000, 30_000, Some(100_000)));
    }

    paint(&mut app);
    assert!(
        !app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, h)| matches!(h, Hit::Compact))
    );
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::Tokens(turn.clone(), 120_000, 30_001, Some(100_000)));
    paint(&mut app);
    assert!(
        app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, h)| matches!(h, Hit::Compact))
    );

    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    assert!(panel.supports_compact());
    assert!(!panel.can_compact());
    assert!(!panel.compact_session());
    paint(&mut app);
    let panel = app.agent.as_mut().unwrap();
    assert!(
        !panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::Compact))
    );
    panel.event(Event::TurnEnded(turn.clone(), TurnStatus::Completed));
    paint(&mut app);

    // Button submits Command::Compact once and blocks duplicate requests until acknowledged.
    click_hit(&mut app, |h| matches!(h, Hit::Compact));
    assert!(app.agent.as_ref().unwrap().compacting());
    assert!(!app.agent.as_ref().unwrap().can_compact());
    assert!(!app.agent.as_mut().unwrap().compact_session());
    let compact_reqs: Vec<u64> = commands
        .borrow()
        .iter()
        .filter_map(|(id, cmd)| matches!(cmd, Command::Compact(s) if s == "sample").then_some(*id))
        .collect();
    assert_eq!(compact_reqs.len(), 1);

    app.agent
        .as_mut()
        .unwrap()
        .event(Event::Acknowledged(compact_reqs[0]));
    assert!(!app.agent.as_ref().unwrap().compacting());
    assert!(app.agent.as_ref().unwrap().can_compact());

    // `/compact` triggers another compaction and clears the composer.
    app.agent.as_mut().unwrap().field.set_text("/compact");
    app.agent_send();
    assert_eq!(app.agent.as_ref().unwrap().field.text(), "");
    let compact_count = commands
        .borrow()
        .iter()
        .filter(|(_, cmd)| matches!(cmd, Command::Compact(s) if s == "sample"))
        .count();
    assert_eq!(compact_count, 2);

    // ItemKind::Compaction stays visible even when the preceding process collapses.
    let panel = app.agent.as_mut().unwrap();
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.event(Event::Item(
        turn.clone(),
        Item {
            id: "cmd1".into(),
            kind: ItemKind::Command,
            text: "ls".into(),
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
    panel.event(Event::Item(
        turn.clone(),
        Item {
            id: "cmp1".into(),
            kind: ItemKind::Compaction,
            text: "Context compacted".into(),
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
    panel.event(Event::TurnEnded(turn, TurnStatus::Completed));
    paint(&mut app);

    let compaction = app
        .agent
        .as_mut()
        .unwrap()
        .transcript()
        .unwrap()
        .cards
        .iter()
        .find(|card| card.item.kind == ItemKind::Compaction)
        .expect("compaction card in transcript");
    assert!(compaction.display_height() > 0.0);
}

#[test]
fn p0_history_search_focus_rename_archive_and_fork() {
    let mut app = blank_app(false);
    app.toggle_agent();
    let (provider, commands, _) = RecordingProvider::new();
    {
        let panel = app.agent.as_mut().unwrap();
        panel.provider = Some(Box::new(provider));
        panel.width = 560.0;
        panel.connection = Connection::Ready;
        panel.capabilities = winc_agent::Capabilities {
            rename: true,
            archive: true,
            fork: true,
            ..Default::default()
        };
        panel.opening = Some(Opening {
            request: 1,
            send: false,
            is_new: true,
        });
        panel.event(Event::SessionOpened(
            1,
            Session {
                id: "s1".into(),
                cwd: PathBuf::from("/project"),
                title: "Fix login".into(),
                model: None,
                effort: None,
                updated_at: None,
            },
            Vec::new(),
            None,
        ));
        panel.refresh_history();
    }
    let hist_req = commands
        .borrow()
        .iter()
        .rev()
        .find_map(|(id, cmd)| matches!(cmd, Command::History(None)).then_some(*id))
        .expect("history request");
    app.agent.as_mut().unwrap().event(Event::History(
        hist_req,
        vec![
            Session {
                id: "s1".into(),
                cwd: PathBuf::from("/project"),
                title: "Fix login".into(),
                model: None,
                effort: None,
                updated_at: None,
            },
            Session {
                id: "s2".into(),
                cwd: PathBuf::from("/project"),
                title: "Add dark mode".into(),
                model: None,
                effort: None,
                updated_at: None,
            },
        ],
        None,
    ));

    app.agent.as_mut().unwrap().show_tab(Tab::History);
    click_hit(&mut app, |h| matches!(h, Hit::HistorySearchFocus));
    app.agent
        .as_mut()
        .unwrap()
        .active_field_mut()
        .set_text("dark");
    app.composer_changed();
    let filtered: Vec<&str> = app
        .agent
        .as_ref()
        .unwrap()
        .filtered_history()
        .iter()
        .map(|s| s.id.as_str())
        .collect();
    assert_eq!(filtered, vec!["s2"]);
    paint(&mut app);
    assert!(
        app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, h)| matches!(h, Hit::HistorySearchClear))
    );

    // Regression: clicking the composer clears History search focus.
    let composer = app.agent.as_ref().unwrap().field.view.area;
    assert!(app.agent_click(composer.x + composer.w * 0.5, composer.y + composer.h * 0.5));
    assert!(!app.agent.as_ref().unwrap().history_field_focused());

    click_hit(&mut app, |h| matches!(h, Hit::HistorySearchFocus));
    click_hit(&mut app, |h| matches!(h, Hit::HistorySearchClear));
    assert_eq!(app.agent.as_ref().unwrap().filtered_history().len(), 2);

    // Hovering row "s1" reveals Rename, Archive, and Fork actions; rename commits updated title.
    paint(&mut app);
    let row_s1 = app
        .agent
        .as_ref()
        .unwrap()
        .hits
        .iter()
        .find_map(|(r, h)| matches!(h, Hit::ChooseSession(_, id) if id == "s1").then_some(*r))
        .expect("session s1 row");
    app.pointer.cursor_inside = true;
    app.on_mouse_move(row_s1.x + row_s1.w * 0.5, row_s1.y + row_s1.h * 0.5);
    paint(&mut app);
    let hits = &app.agent.as_ref().unwrap().hits;
    assert!(
        hits.iter()
            .any(|(_, h)| matches!(h, Hit::StartRenameSession(_, id) if id == "s1"))
    );
    assert!(
        hits.iter()
            .any(|(_, h)| matches!(h, Hit::ArchiveSession(_, id) if id == "s1"))
    );
    assert!(
        hits.iter()
            .any(|(_, h)| matches!(h, Hit::ForkSession(_, id) if id == "s1"))
    );

    click_hit(
        &mut app,
        |h| matches!(h, Hit::StartRenameSession(_, id) if id == "s1"),
    );
    app.agent
        .as_mut()
        .unwrap()
        .active_field_mut()
        .set_text("Renamed login");
    assert!(app.agent.as_mut().unwrap().commit_rename_session());
    assert!(commands.borrow().iter().any(|(_, cmd)| matches!(
        cmd,
        Command::RenameSession { session, title } if session == "s1" && title == "Renamed login"
    )));
    assert_eq!(
        app.agent
            .as_ref()
            .unwrap()
            .history()
            .iter()
            .find(|s| s.id == "s1")
            .map(|s| s.title.as_str()),
        Some("Renamed login")
    );

    // Archive is blocked while active turn is running; once idle it clears selected draft/attachments.
    let busy_turn = TurnKey {
        session: "s1".into(),
        turn: "t-busy".into(),
    };
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnStarted(None, busy_turn.clone()));
    app.agent.as_mut().unwrap().archive_session("s1".into());
    assert!(
        !commands
            .borrow()
            .iter()
            .any(|(_, cmd)| matches!(cmd, Command::ArchiveSession(_)))
    );
    app.agent
        .as_mut()
        .unwrap()
        .event(Event::TurnEnded(busy_turn, TurnStatus::Completed));

    {
        let panel = app.agent.as_mut().unwrap();
        panel.field.set_text("unsent draft");
        panel.push_attachment(editor::Attachment::new(
            "file.rs".into(),
            1,
            1,
            "fn x() {}".into(),
            false,
            false,
        ));
        panel.archive_session("s1".into());
    }
    assert!(
        commands
            .borrow()
            .iter()
            .any(|(_, cmd)| matches!(cmd, Command::ArchiveSession(id) if id == "s1"))
    );
    let panel = app.agent.as_ref().unwrap();
    assert_eq!(panel.selected_id(), None);
    assert!(panel.field.text().is_empty());
    assert!(panel.attachments.is_empty());

    // Fork current session via `/fork`.
    app.agent.as_mut().unwrap().choose("s2".into());
    let resume_req = commands
        .borrow()
        .iter()
        .rev()
        .find_map(|(id, cmd)| matches!(cmd, Command::Resume(s) if s == "s2").then_some(*id))
        .expect("resume s2");
    app.agent.as_mut().unwrap().event(Event::SessionOpened(
        resume_req,
        Session {
            id: "s2".into(),
            cwd: PathBuf::from("/project"),
            title: "Add dark mode".into(),
            model: None,
            effort: None,
            updated_at: None,
        },
        Vec::new(),
        None,
    ));
    app.agent.as_mut().unwrap().field.set_text("/fork");
    app.agent_send();
    assert!(
        commands
            .borrow()
            .iter()
            .any(|(_, cmd)| matches!(cmd, Command::ForkSession(id) if id == "s2"))
    );
}

#[test]
fn side_chat_waits_for_acp_plan_confirmation_and_keeps_main_preferences() {
    let (mut app, turn) = test_panel(0);
    let (provider, commands, _) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.backend = Backend::OpenCode;
    panel.plan_only = true;
    panel.provider = Some(Box::new(provider));
    panel.saved_preferences.mode = Some("build".into());
    panel.field.set_text("explain the design");

    let modes = vec![
        ModeOption {
            id: "build".into(),
            name: "Build".into(),
            description: String::new(),
        },
        ModeOption {
            id: "plan".into(),
            name: "Plan".into(),
            description: String::new(),
        },
    ];
    panel.send();
    assert!(commands.borrow().is_empty());

    panel.event(Event::SessionModes(
        turn.session.clone(),
        modes.clone(),
        Some("build".into()),
    ));
    let request = commands.borrow()[0].0;
    assert!(matches!(
        &commands.borrow()[0].1,
        Command::SetMode { session, mode } if session == &turn.session && mode == "plan"
    ));
    panel.send();
    assert_eq!(commands.borrow().len(), 1);
    panel.event(Event::RequestFailed(request, Failure::Rejected(-32601)));
    panel.send();
    assert_eq!(commands.borrow().len(), 1);
    assert_eq!(panel.field.text(), "explain the design");

    panel.event(Event::SessionModes(
        turn.session.clone(),
        modes,
        Some("plan".into()),
    ));
    assert!(panel.plan_mode());
    assert!(!panel.set_plan_mode(false));
    assert_eq!(panel.saved_preferences.mode.as_deref(), Some("build"));
    assert!(!panel.preferences_dirty);
    panel.send();
    assert!(matches!(
        &commands.borrow()[1].1,
        Command::Send { session, text, .. } if session == &turn.session && text == "explain the design"
    ));
}

#[test]
fn codex_side_chat_sends_plan_turns_without_changing_main_mode() {
    let (mut app, _) = test_panel(0);
    let (provider, commands, _) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.capabilities.plan_mode = true;
    panel.provider = Some(Box::new(provider));
    assert!(!panel.plan_mode());

    panel.plan_only = true;
    assert!(panel.plan_mode());
    assert!(!panel.toggle_plan_mode());
    panel.field.set_text("explain the design");
    panel.send();
    assert!(matches!(
        &commands.borrow()[0].1,
        Command::Send {
            plan_mode: true,
            ..
        }
    ));
    panel.plan_only = false;
    assert!(!panel.plan_mode());
}

#[test]
fn history_tab_merges_all_clients_sorts_by_updated_at_and_routes_cross_client_actions() {
    let (mut app, _) = test_panel(0);
    let root = PathBuf::from("/project");
    let (codex_provider, codex_cmds, _) = RecordingProvider::new();
    let (claude_provider, claude_cmds, _) = RecordingProvider::new();

    {
        let panel = app.agent.as_mut().unwrap();
        panel.root = Some(root.clone());
        panel.workspace_root = None;
        panel.standalone = true;
        panel.provider = Some(Box::new(codex_provider));
        panel.capabilities.rename = true;
        panel.capabilities.archive = true;
        panel.refresh_history();
        let req = codex_cmds
            .borrow()
            .iter()
            .find_map(|(id, cmd)| matches!(cmd, Command::History(None)).then_some(*id))
            .expect("codex history request");
        panel.event(Event::History(
            req,
            vec![Session {
                id: "codex-1".into(),
                cwd: root.clone(),
                title: "Codex refactor".into(),
                model: None,
                effort: None,
                updated_at: Some(1_700_000_200),
            }],
            None,
        ));

        let mut claude = Box::new(Panel::new());
        claude.backend = Backend::Claude;
        claude.root = Some(root.clone());
        claude.workspace_root = None;
        claude.standalone = true;
        claude.connection = Connection::Ready;
        claude.capabilities.rename = true;
        claude.capabilities.archive = true;
        claude.provider = Some(Box::new(claude_provider));
        claude.refresh_history();
        let claude_req = claude_cmds
            .borrow()
            .iter()
            .find_map(|(id, cmd)| matches!(cmd, Command::History(None)).then_some(*id))
            .expect("claude history request");
        claude.event(Event::History(
            claude_req,
            vec![
                Session {
                    id: "claude-new".into(),
                    cwd: root.clone(),
                    title: "Claude newest task".into(),
                    model: None,
                    effort: None,
                    updated_at: Some(1_700_000_500),
                },
                Session {
                    id: "claude-old".into(),
                    cwd: root.clone(),
                    title: "Claude older task".into(),
                    model: None,
                    effort: None,
                    updated_at: Some(1_700_000_100),
                },
            ],
            None,
        ));
        panel.parked_backends.insert(Backend::Claude, claude);
        panel.show_tab(Tab::History);
    }

    // Merged order is sorted newest-first across clients, with untimestamped entries last.
    let ids: Vec<(Backend, &str)> = app
        .agent
        .as_ref()
        .unwrap()
        .filtered_history_entries()
        .into_iter()
        .map(|e| (e.backend, e.session.id.as_str()))
        .collect();
    assert_eq!(
        ids,
        vec![
            (Backend::Claude, "claude-new"),
            (Backend::Codex, "codex-1"),
            (Backend::Claude, "claude-old"),
            (Backend::Codex, "sample"),
        ]
    );

    // Filter pills narrow by client and restore to all.
    paint(&mut app);
    click_hit(&mut app, |h| {
        matches!(h, Hit::HistoryBackendFilter(Some(Backend::Claude)))
    });
    let claude_only: Vec<&str> = app
        .agent
        .as_ref()
        .unwrap()
        .filtered_history_entries()
        .into_iter()
        .map(|e| e.session.id.as_str())
        .collect();
    assert_eq!(claude_only, vec!["claude-new", "claude-old"]);

    click_hit(&mut app, |h| matches!(h, Hit::HistoryBackendFilter(None)));
    assert_eq!(
        app.agent.as_ref().unwrap().filtered_history_entries().len(),
        4
    );

    // Cross-client inline rename and archive route directly to the parked Claude backend.
    paint(&mut app);
    let row = app
        .agent
        .as_ref()
        .unwrap()
        .hits
        .iter()
        .find_map(|(r, h)| {
            matches!(h, Hit::ChooseSession(Backend::Claude, id) if id == "claude-old").then_some(*r)
        })
        .expect("claude-old row");
    app.pointer.cursor_inside = true;
    app.on_mouse_move(row.x + row.w * 0.5, row.y + row.h * 0.5);
    paint(&mut app);
    click_hit(
        &mut app,
        |h| matches!(h, Hit::StartRenameSession(Backend::Claude, id) if id == "claude-old"),
    );
    app.agent
        .as_mut()
        .unwrap()
        .active_field_mut()
        .set_text("Claude renamed");
    assert!(app.agent.as_mut().unwrap().commit_rename_session());
    assert!(claude_cmds.borrow().iter().any(|(_, cmd)| matches!(
        cmd,
        Command::RenameSession { session, title }
            if session == "claude-old" && title == "Claude renamed"
    )));

    paint(&mut app);
    app.on_mouse_move(row.x + row.w * 0.5, row.y + row.h * 0.5);
    paint(&mut app);
    click_hit(
        &mut app,
        |h| matches!(h, Hit::ArchiveSession(Backend::Claude, id) if id == "claude-old"),
    );
    assert!(claude_cmds.borrow().iter().any(|(_, cmd)| matches!(
        cmd,
        Command::ArchiveSession(id) if id == "claude-old"
    )));

    // Clicking a Claude history row while Codex is active switches to Claude and resumes it.
    paint(&mut app);
    click_hit(
        &mut app,
        |h| matches!(h, Hit::ChooseSession(Backend::Claude, id) if id == "claude-new"),
    );
    let panel = app.agent.as_ref().unwrap();
    assert_eq!(panel.backend, Backend::Claude);
    assert!(panel.tab == Tab::Chat);
    assert!(claude_cmds.borrow().iter().any(|(_, cmd)| matches!(
        cmd,
        Command::Resume(id) if id == "claude-new"
    )));
}

#[test]
fn session_preferences_isolate_tabs_and_do_not_clobber_defaults_on_select() {
    let (mut app, _) = test_panel(0);
    let (provider, commands, _) = RecordingProvider::new();
    {
        let panel = app.agent.as_mut().unwrap();
        panel.backend = Backend::Codex;
        panel.provider = Some(Box::new(provider));
        panel.connection = Connection::Ready;
        panel.conversations.insert(
            "s1".into(),
            Conversation::new(Session {
                id: "s1".into(),
                cwd: PathBuf::from("/project"),
                title: "One".into(),
                model: None,
                effort: None,
                updated_at: None,
            }),
        );
        panel.conversations.insert(
            "s2".into(),
            Conversation::new(Session {
                id: "s2".into(),
                cwd: PathBuf::from("/project"),
                title: "Two".into(),
                model: None,
                effort: None,
                updated_at: None,
            }),
        );

        panel.select("s1".into());
        panel.choose_permissions(PermissionMode::FullAccess);
        panel.choose_model("model-a".into());
        panel.choose_effort("high".into());

        panel.select("s2".into());
        panel.choose_permissions(PermissionMode::Ask);
        panel.choose_model("model-b".into());
        panel.choose_effort("low".into());

        // Switching back to s1 must not clobber defaults (which stay at s2's latest explicit choice)
        // or contaminate s2's per-session record.
        panel.select("s1".into());
        assert_eq!(panel.current_permissions(), PermissionMode::FullAccess);
        assert_eq!(panel.conversations["s1"].model.as_deref(), Some("model-a"));
        assert_eq!(panel.conversations["s1"].effort.as_deref(), Some("high"));
        assert_eq!(panel.conversations["s2"].permissions, PermissionMode::Ask);
        assert_eq!(panel.conversations["s2"].model.as_deref(), Some("model-b"));
        assert_eq!(panel.conversations["s2"].effort.as_deref(), Some("low"));
        assert_eq!(panel.default_model.as_deref(), Some("model-b"));
        assert_eq!(panel.default_effort.as_deref(), Some("low"));
        assert_eq!(panel.saved_preferences.model.as_deref(), Some("model-b"));
        assert_eq!(panel.saved_preferences.effort.as_deref(), Some("low"));

        panel.field.set_text("hello s1");
        panel.send();
        panel.select("s2".into());
        panel.field.set_text("hello s2");
        panel.send();
    }
    app.persist_agent_preferences();

    let sent_permissions: Vec<(String, PermissionMode)> = commands
        .borrow()
        .iter()
        .filter_map(|(_, cmd)| match cmd {
            Command::Send {
                session,
                permissions,
                ..
            } => Some((session.clone(), *permissions)),
            _ => None,
        })
        .collect();
    assert_eq!(
        sent_permissions,
        vec![
            ("s1".into(), PermissionMode::FullAccess),
            ("s2".into(), PermissionMode::Ask),
        ]
    );
    assert_eq!(
        app.state
            .agent_session_preferences
            .get("codex:s1")
            .and_then(|p| p.permissions),
        Some(PermissionMode::FullAccess)
    );
    assert_eq!(
        app.state
            .agent_session_preferences
            .get("codex:s2")
            .and_then(|p| p.permissions),
        Some(PermissionMode::Ask)
    );
}

#[test]
fn new_session_records_preferences_and_reopen_restores_via_pending_restore() {
    let (mut app, _) = test_panel(0);
    let (codex_provider, _, _) = RecordingProvider::new();
    {
        let panel = app.agent.as_mut().unwrap();
        panel.backend = Backend::Codex;
        panel.provider = Some(Box::new(codex_provider));
        panel.connection = Connection::Ready;
        panel.permissions = PermissionMode::AutoReview;
        panel.default_model = Some("gpt-5".into());
        panel.default_effort = Some("medium".into());
        panel.saved_preferences = winc_config::AgentPreferences {
            mode: None,
            model: Some("gpt-5".into()),
            effort: Some("medium".into()),
        };
        panel.opening = Some(Opening {
            request: 42,
            send: false,
            is_new: true,
        });
        panel.event(Event::SessionOpened(
            42,
            Session {
                id: "codex-new".into(),
                cwd: PathBuf::from("/project"),
                title: String::new(),
                model: None,
                effort: None,
                updated_at: None,
            },
            Vec::new(),
            None,
        ));
    }
    app.persist_agent_preferences();
    assert_eq!(
        app.state
            .agent_session_preferences
            .get("codex:codex-new")
            .and_then(|p| p.permissions),
        Some(PermissionMode::AutoReview)
    );

    // ACP existing session restore: dispatches SetMode / SetModel / SetEffort asynchronously.
    let (acp_provider, acp_cmds, _) = RecordingProvider::new();
    {
        let panel = app.agent.as_mut().unwrap();
        panel.backend = Backend::Claude;
        panel.provider = Some(Box::new(acp_provider));
        panel.connection = Connection::Ready;
        panel.saved_session_preferences.insert(
            "claude:ses-saved".into(),
            winc_config::AgentSessionPreferences {
                mode: Some("plan".into()),
                model: Some("sonnet".into()),
                effort: Some("high".into()),
                permissions: None,
                skip_permissions: None,
                updated: 100,
            },
        );
        panel.opening = Some(Opening {
            request: 51,
            send: false,
            is_new: false,
        });
        panel.event(Event::SessionOpened(
            51,
            Session {
                id: "ses-saved".into(),
                cwd: PathBuf::from("/project"),
                title: "Saved".into(),
                model: Some("haiku".into()),
                effort: Some("low".into()),
                updated_at: None,
            },
            Vec::new(),
            None,
        ));
        assert_eq!(
            panel.conversations["ses-saved"].mode.as_deref(),
            Some("plan")
        );
        assert_eq!(
            panel.conversations["ses-saved"].model.as_deref(),
            Some("sonnet")
        );
        assert_eq!(
            panel.conversations["ses-saved"].effort.as_deref(),
            Some("high")
        );
        panel.event(Event::SessionModes(
            "ses-saved".into(),
            vec![
                ModeOption {
                    id: "default".into(),
                    name: "Default".into(),
                    description: String::new(),
                },
                ModeOption {
                    id: "plan".into(),
                    name: "Plan".into(),
                    description: String::new(),
                },
            ],
            Some("default".into()),
        ));
        panel.event(Event::SessionModels {
            session: "ses-saved".into(),
            models: vec![
                winc_agent::Model {
                    id: "haiku".into(),
                    name: "Haiku".into(),
                    efforts: vec!["low".into()],
                    default_effort: Some("low".into()),
                    is_default: false,
                },
                winc_agent::Model {
                    id: "sonnet".into(),
                    name: "Sonnet".into(),
                    efforts: vec!["low".into(), "high".into()],
                    default_effort: Some("low".into()),
                    is_default: false,
                },
            ],
            current_model: Some("haiku".into()),
            current_effort: Some("low".into()),
        });
        panel.event(Event::SessionModels {
            session: "ses-saved".into(),
            models: vec![
                winc_agent::Model {
                    id: "haiku".into(),
                    name: "Haiku".into(),
                    efforts: vec!["low".into()],
                    default_effort: Some("low".into()),
                    is_default: false,
                },
                winc_agent::Model {
                    id: "sonnet".into(),
                    name: "Sonnet".into(),
                    efforts: vec!["low".into(), "high".into()],
                    default_effort: Some("low".into()),
                    is_default: false,
                },
            ],
            current_model: Some("sonnet".into()),
            current_effort: Some("low".into()),
        });

        // Existing session without saved preferences keeps backend-reported values.
        panel.opening = Some(Opening {
            request: 52,
            send: false,
            is_new: false,
        });
        panel.event(Event::SessionOpened(
            52,
            Session {
                id: "ses-unrecorded".into(),
                cwd: PathBuf::from("/project"),
                title: "Fresh".into(),
                model: Some("haiku".into()),
                effort: Some("low".into()),
                updated_at: None,
            },
            Vec::new(),
            None,
        ));
        assert_eq!(
            panel.conversations["ses-unrecorded"].model.as_deref(),
            Some("haiku")
        );
        assert_eq!(
            panel.conversations["ses-unrecorded"].effort.as_deref(),
            Some("low")
        );
        assert!(!panel.conversations["ses-unrecorded"].pending_restore.has_pending_work());
    }

    let cmds = acp_cmds.borrow();
    assert!(cmds.iter().any(|(_, c)| matches!(
        c,
        Command::SetMode { session, mode } if session == "ses-saved" && mode == "plan"
    )));
    assert!(cmds.iter().any(|(_, c)| matches!(
        c,
        Command::SetModel { session, model } if session == "ses-saved" && model == "sonnet"
    )));
    assert!(cmds.iter().any(|(_, c)| matches!(
        c,
        Command::SetEffort { session, effort } if session == "ses-saved" && effort == "high"
    )));
}

#[test]
fn restore_shell_tabs_restores_per_session_preferences_and_falls_back_when_missing() {
    struct TestShell;
    impl crate::shell::ShellHost for TestShell {}

    let (mut app, _) = test_panel(0);
    app.shell = Some(Box::new(TestShell));
    app.config.agent_enabled = Some(true);
    app.config.agent_executable = Some("winc-nonexistent-test-cli".to_owned());
    let root = app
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
    app.state.agent_permissions = PermissionMode::AutoReview;
    app.state.remember_agent_session_preferences(
        "codex:tab-a".into(),
        winc_config::AgentSessionPreferences {
            permissions: Some(PermissionMode::FullAccess),
            model: Some("model-a".into()),
            effort: Some("high".into()),
            updated: 1,
            ..winc_config::AgentSessionPreferences::default()
        },
    );
    app.state.remember_agent_session_preferences(
        "codex:tab-b".into(),
        winc_config::AgentSessionPreferences {
            permissions: Some(PermissionMode::Ask),
            model: Some("model-b".into()),
            effort: Some("low".into()),
            updated: 2,
            ..winc_config::AgentSessionPreferences::default()
        },
    );
    app.restore_shell_tabs(
        root,
        None,
        vec![
            crate::shell::ShellSavedTab {
                session_id: "tab-a".into(),
                backend_key: "codex".into(),
                title: "A".into(),
                bot_id: None,
                order: 1,
                active: true,
            },
            crate::shell::ShellSavedTab {
                session_id: "tab-b".into(),
                backend_key: "codex".into(),
                title: "B".into(),
                bot_id: None,
                order: 2,
                active: false,
            },
            crate::shell::ShellSavedTab {
                session_id: "tab-c".into(),
                backend_key: "codex".into(),
                title: "C".into(),
                bot_id: None,
                order: 3,
                active: false,
            },
        ],
    );
    let panel = app.agent.as_ref().unwrap();
    assert_eq!(
        panel.conversations["tab-a"].permissions,
        PermissionMode::FullAccess
    );
    assert_eq!(panel.conversations["tab-a"].model.as_deref(), Some("model-a"));
    assert_eq!(panel.conversations["tab-a"].effort.as_deref(), Some("high"));
    assert_eq!(panel.conversations["tab-b"].permissions, PermissionMode::Ask);
    assert_eq!(panel.conversations["tab-b"].model.as_deref(), Some("model-b"));
    assert_eq!(panel.conversations["tab-b"].effort.as_deref(), Some("low"));
    assert_eq!(
        panel.conversations["tab-c"].permissions,
        PermissionMode::AutoReview
    );
}

#[test]
fn current_skip_permissions_follows_selected_conversation_and_falls_back() {
    let (mut app, _) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.backend = Backend::Antigravity;
    panel.conversations.clear();
    panel.selected = None;

    panel.antigravity_skip_permissions = false;
    assert!(!panel.current_skip_permissions());
    panel.antigravity_skip_permissions = true;
    assert!(panel.current_skip_permissions());

    let mut conv_a = Conversation::new(Session {
        id: "ag-a".into(),
        cwd: PathBuf::from("/workspace"),
        title: "A".into(),
        model: None,
        effort: None,
        updated_at: None,
    });
    conv_a.skip_permissions = false;
    let mut conv_b = Conversation::new(Session {
        id: "ag-b".into(),
        cwd: PathBuf::from("/workspace"),
        title: "B".into(),
        model: None,
        effort: None,
        updated_at: None,
    });
    conv_b.skip_permissions = true;
    panel.conversations.insert("ag-a".into(), conv_a);
    panel.conversations.insert("ag-b".into(), conv_b);

    panel.select("ag-a".into());
    assert!(!panel.current_skip_permissions());
    panel.select("ag-b".into());
    assert!(panel.current_skip_permissions());
    panel.antigravity_skip_permissions = false;
    assert!(panel.current_skip_permissions());
    panel.select("ag-a".into());
    assert!(!panel.current_skip_permissions());
}

#[test]
fn restore_shell_tabs_syncs_antigravity_skip_permissions_to_panel_and_parked() {
    struct TestShell;
    impl crate::shell::ShellHost for TestShell {}

    let (mut app, _) = test_panel(0);
    app.shell = Some(Box::new(TestShell));
    app.config.agent_enabled = Some(true);
    app.config.agent_executable = Some("winc-nonexistent-test-cli".to_owned());
    let root = app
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
        panel.antigravity_skip_permissions = false;
    }
    app.state.remember_agent_session_preferences(
        "antigravity:ag-active".into(),
        winc_config::AgentSessionPreferences {
            skip_permissions: Some(true),
            updated: 1,
            ..winc_config::AgentSessionPreferences::default()
        },
    );
    app.restore_shell_tabs(
        root,
        None,
        vec![
            crate::shell::ShellSavedTab {
                session_id: "codex-1".into(),
                backend_key: "codex".into(),
                title: "Codex".into(),
                bot_id: None,
                order: 1,
                active: false,
            },
            crate::shell::ShellSavedTab {
                session_id: "ag-active".into(),
                backend_key: "antigravity".into(),
                title: "AG".into(),
                bot_id: None,
                order: 2,
                active: true,
            },
        ],
    );
    let panel = app.agent.as_ref().unwrap();
    assert_eq!(panel.backend, Backend::Antigravity);
    assert!(panel.current_skip_permissions());
    assert!(panel.antigravity_skip_permissions);
    let parked_codex = panel.parked_backends.get(&Backend::Codex).unwrap();
    assert!(!parked_codex.antigravity_skip_permissions);
}

#[test]
fn toggle_antigravity_skip_permissions_flips_from_conversation_state() {
    let (mut app, _) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.backend = Backend::Antigravity;
    panel.conversations.clear();
    panel.antigravity_skip_permissions = false;
    let mut conv = Conversation::new(Session {
        id: "ag-1".into(),
        cwd: PathBuf::from("/workspace"),
        title: "AG-1".into(),
        model: None,
        effort: None,
        updated_at: None,
    });
    conv.skip_permissions = true;
    panel.conversations.insert("ag-1".into(), conv);
    panel.selected = Some("ag-1".into());

    app.toggle_antigravity_skip_permissions();

    let panel = app.agent.as_ref().unwrap();
    assert!(!panel.antigravity_skip_permissions);
    assert!(!panel.current_skip_permissions());
    assert!(!panel.conversations["ag-1"].skip_permissions);
    assert_eq!(
        app.state
            .agent_session_preferences
            .get("antigravity:ag-1")
            .and_then(|prefs| prefs.skip_permissions),
        Some(false)
    );
}

#[test]
fn pending_antigravity_pool_rebind_triggers_only_when_skip_permissions_differs() {
    let (mut app, _) = test_panel(0);
    let (provider, _commands, _) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.backend = Backend::Antigravity;
    panel.provider = Some(Box::new(provider));
    panel.connection = Connection::Ready;
    panel.antigravity_skip_permissions = false;
    panel.conversations.clear();

    let mut conv_normal = Conversation::new(Session {
        id: "ag-normal".into(),
        cwd: PathBuf::from("/workspace"),
        title: "Normal".into(),
        model: None,
        effort: None,
        updated_at: None,
    });
    conv_normal.skip_permissions = false;
    let mut conv_skip = Conversation::new(Session {
        id: "ag-skip".into(),
        cwd: PathBuf::from("/workspace"),
        title: "Skip".into(),
        model: None,
        effort: None,
        updated_at: None,
    });
    conv_skip.skip_permissions = true;
    panel.conversations.insert("ag-normal".into(), conv_normal);
    panel.conversations.insert("ag-skip".into(), conv_skip);

    panel.select("ag-normal".into());
    assert_eq!(app.pending_antigravity_pool_rebind(), None);

    app.agent.as_mut().unwrap().select("ag-skip".into());
    assert_eq!(app.pending_antigravity_pool_rebind(), Some(true));

    app.agent.as_mut().unwrap().antigravity_skip_permissions = true;
    assert_eq!(app.pending_antigravity_pool_rebind(), None);

    app.agent.as_mut().unwrap().select("ag-normal".into());
    assert_eq!(app.pending_antigravity_pool_rebind(), Some(false));

    app.agent.as_mut().unwrap().backend = Backend::Codex;
    assert_eq!(app.pending_antigravity_pool_rebind(), None);
}

#[test]
fn toggle_antigravity_skip_permissions_is_noop_on_other_backends() {
    let (mut app, _) = test_panel(0);
    let panel = app.agent.as_mut().unwrap();
    panel.backend = Backend::Codex;
    panel.antigravity_skip_permissions = false;
    panel.conversations.clear();
    let mut conv = Conversation::new(Session {
        id: "codex-1".into(),
        cwd: PathBuf::from("/workspace"),
        title: "Codex-1".into(),
        model: None,
        effort: None,
        updated_at: None,
    });
    conv.skip_permissions = false;
    panel.conversations.insert("codex-1".into(), conv);
    panel.selected = Some("codex-1".into());

    app.toggle_antigravity_skip_permissions();

    let panel = app.agent.as_ref().unwrap();
    assert!(!panel.antigravity_skip_permissions);
    assert!(!panel.conversations["codex-1"].skip_permissions);
    assert!(
        !app.state
            .agent_session_preferences
            .contains_key("codex:codex-1")
    );
}

#[test]
fn close_skip_permissions_tab_requests_rebind_to_normal_neighbor() {
    let (mut app, _) = test_panel(0);
    let (provider, _commands, _) = RecordingProvider::new();
    let root = PathBuf::from("/workspace");
    let panel = app.agent.as_mut().unwrap();
    panel.backend = Backend::Antigravity;
    panel.provider = Some(Box::new(provider));
    panel.connection = Connection::Ready;
    panel.workspace_root = Some(root.clone());
    panel.root = Some(root.clone());
    panel.antigravity_skip_permissions = true;
    panel.conversations.clear();

    let mut conv_normal = Conversation::new(Session {
        id: "ag-normal".into(),
        cwd: root.clone(),
        title: "Normal".into(),
        model: None,
        effort: None,
        updated_at: None,
    });
    conv_normal.order = 1;
    conv_normal.skip_permissions = false;

    let mut conv_skip = Conversation::new(Session {
        id: "ag-skip".into(),
        cwd: root.clone(),
        title: "Skip".into(),
        model: None,
        effort: None,
        updated_at: None,
    });
    conv_skip.order = 2;
    conv_skip.skip_permissions = true;

    panel.conversations.insert("ag-normal".into(), conv_normal);
    panel.conversations.insert("ag-skip".into(), conv_skip);
    panel.selected = Some("ag-skip".into());

    app.close_shell_session(root, None, "antigravity", "ag-skip");

    let panel = app.agent.as_ref().unwrap();
    assert_eq!(panel.selected.as_deref(), Some("ag-normal"));
    assert_eq!(app.pending_antigravity_pool_rebind(), Some(false));
}

#[test]
fn shell_mode_persists_agent_preferences_without_classic_window_or_recent_state() {
    struct TestShell;
    impl crate::shell::ShellHost for TestShell {}

    let dir = std::env::temp_dir().join(format!(
        "winc-ade-persist-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let state_path = dir.join("state.json");
    let dummy_file = dir.join("note.txt");
    std::fs::write(&dummy_file, "hello").unwrap();

    let (mut app, _) = test_panel(0);
    app.shell = Some(Box::new(TestShell));
    app.shell_skip_classic_restore = true;
    app.store.state_path = Some(state_path.clone());
    app.editor.workspace = Some(winc_editor::Workspace::open(&dir).unwrap());

    app.update_state(|state| {
        state.agent_permissions = PermissionMode::FullAccess;
    });
    if let Some(panel) = app.agent.as_mut() {
        panel.backend = Backend::Antigravity;
        panel.saved_preferences = winc_config::AgentPreferences {
            mode: Some("default".into()),
            model: Some("gemini-test".into()),
            effort: Some("high".into()),
        };
        panel.preferences_dirty = true;
        panel.dirty_session_preferences.insert(
            "antigravity:sess-1".into(),
            winc_config::AgentSessionPreferences {
                mode: Some("default".into()),
                model: Some("gemini-session".into()),
                effort: Some("medium".into()),
                permissions: Some(PermissionMode::AutoReview),
                skip_permissions: Some(true),
                updated: 42,
            },
        );
    }
    app.persist_agent_preferences();

    // 尝试触发所有经典 Winc 状态写入路径；外壳模式下均应被守卫跳过。
    app.remember_workspace();
    app.note_opened_file(&dummy_file);
    app.save_session();
    app.remember_session();
    app.persist_window_frame();
    app.remember_window();
    app.remember_panel_width();

    let reloaded = winc_config::State::load_from(&state_path);
    assert_eq!(reloaded.agent_permissions, PermissionMode::FullAccess);
    assert_eq!(
        reloaded
            .agent_preferences
            .get("antigravity")
            .and_then(|p| p.model.as_deref()),
        Some("gemini-test")
    );
    assert_eq!(
        reloaded
            .agent_preferences
            .get("antigravity")
            .and_then(|p| p.effort.as_deref()),
        Some("high")
    );
    let sess = reloaded
        .agent_session_preferences
        .get("antigravity:sess-1")
        .expect("session preferences should persist to disk");
    assert_eq!(sess.skip_permissions, Some(true));
    assert_eq!(sess.permissions, Some(PermissionMode::AutoReview));
    assert_eq!(sess.model.as_deref(), Some("gemini-session"));
    assert_eq!(sess.effort.as_deref(), Some("medium"));

    // 经典 Winc 窗口与最近目录状态未被写入污染。
    assert!(reloaded.last.is_none());
    assert!(reloaded.recent.is_empty());
    assert!(reloaded.recent_files.is_empty());
    assert!(reloaded.sessions.is_empty());
    assert!(reloaded.window.is_none());
    assert!(reloaded.panel_width.is_none());

    let _ = std::fs::remove_dir_all(&dir);
}
