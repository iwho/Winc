use super::*;

#[test]
fn quitting_with_a_parked_agent_task_requires_confirmation() {
    use winit::keyboard::{Key, NamedKey};

    let (mut app, turn) = test_panel(1);
    app.config.confirm_close = Some(false);
    let panel = app.agent.as_mut().unwrap();
    panel.conversations.get_mut(&turn.session).unwrap().running = Some(turn.clone());
    let context = app.take_agent_context();
    let root = PathBuf::from("parked");
    app.park_agent_context(root.clone(), context);

    assert!(app.asks_before_quit());
    app.ask_quit();
    assert!(app.quit_pending() && !app.closing.quit_requested);
    assert!(app.alert_key(&Key::Named(NamedKey::Escape), false));
    assert!(!app.quit_pending() && !app.closing.quit_requested);
    assert!(app.agent_busy_on_quit());

    app.ask_quit();
    assert!(app.alert_key(&Key::Named(NamedKey::Enter), false));
    assert!(app.closing.quit_requested);
}

/// 停放工作树时，空闲 Agent 的连接立即释放；正在执行的任务保留连接直到结束。
#[test]
fn parking_worktrees_keeps_idle_agent_processes_during_the_grace_period() {
    let (idle_provider, ..) = RecordingProvider::new();
    let mut idle = Panel::new();
    idle.provider = Some(Box::new(idle_provider));

    let (busy_provider, ..) = RecordingProvider::new();
    let mut busy = Panel::new();
    busy.provider = Some(Box::new(busy_provider));
    busy.opening = Some(Opening {
        request: 1,
        send: false,
        is_new: true,
    });

    let mut idle_context = WorktreeAgentContext::new(Some(Box::new(idle)));
    let start = Instant::now();
    idle_context.release_expired_idle_provider(start);
    assert!(idle_context.primary.as_ref().unwrap().provider.is_some());
    assert_eq!(
        idle_context.next_provider_release(),
        Some(start + PARKED_PROVIDER_GRACE)
    );
    idle_context
        .release_expired_idle_provider(start + PARKED_PROVIDER_GRACE - Duration::from_millis(1));
    assert!(idle_context.primary.as_ref().unwrap().provider.is_some());
    idle_context.release_expired_idle_provider(start + PARKED_PROVIDER_GRACE);
    assert!(idle_context.primary.as_ref().unwrap().provider.is_none());
    assert_eq!(idle_context.state(), WorktreeAgentState::Idle);

    let mut busy_context = WorktreeAgentContext::new(Some(Box::new(busy)));
    busy_context.release_expired_idle_provider(start);
    assert!(busy_context.primary.as_ref().unwrap().provider.is_some());
    assert_eq!(busy_context.next_provider_release(), None);
    assert_eq!(busy_context.state(), WorktreeAgentState::Running);
}

#[test]
fn completion_notification_restores_its_worktree_backend_and_session() {
    let base = test_temp_dir("agent-notification-focus");
    let workspace = base.with_file_name(format!(
        "agent-notification-focus-feat-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&workspace).unwrap();

    let mut app = app_in_dir(&base);
    let root = app.editor.root().unwrap().to_path_buf();

    let (provider, ..) = RecordingProvider::new();
    let mut claude = Box::new(Panel::new());
    claude.shown = false;
    claude.backend = Backend::Claude;
    claude.root = Some(workspace.clone());
    claude.workspace_root = Some(root.clone());
    claude.connection = Connection::Ready;
    let (claude_provider, ..) = RecordingProvider::new();
    claude.provider = Some(Box::new(claude_provider));
    let mut conversation = Conversation::new(Session {
        id: "finished".into(),
        cwd: workspace.clone(),
        title: "Finished task".into(),
        model: None,
        effort: None,
        updated_at: None,
    });
    conversation.loaded = true;
    claude.conversations.insert("finished".into(), conversation);

    let mut panel = Box::new(Panel::new());
    panel.shown = false;
    panel.backend = Backend::Codex;
    panel.root = Some(workspace.clone());
    panel.workspace_root = Some(root);
    panel.connection = Connection::Ready;
    panel.provider = Some(Box::new(provider));
    panel.parked_backends.insert(Backend::Claude, claude);
    app.worktree_agents
        .insert(workspace.clone(), WorktreeAgentContext::new(Some(panel)));

    let notice = AgentNotification {
        kind: AgentNotificationKind::Completed,
        body: "Finished task completed".into(),
        workspace: base.join("..").join(workspace.file_name().unwrap()),
        session: "finished".into(),
        backend: Backend::Claude,
    };
    assert!(app.retains_agent_session(&notice));
    app.focus_agent_notification(&notice);

    assert_eq!(app.editor.root(), Some(workspace.as_path()));
    assert!(app.owns_agent_workspace(&workspace));
    assert_eq!(app.focus, Focus::Agent);
    let panel = app.agent.as_ref().unwrap();
    assert!(panel.shown);
    assert_eq!(panel.backend, Backend::Claude);
    assert_eq!(panel.selected.as_deref(), Some("finished"));
    assert!(matches!(panel.tab, Tab::Chat));

    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_dir_all(&workspace);
}

#[test]
fn worktree_selector_hidden_without_git_and_shown_in_the_top_tabs_with_git() {
    // Standalone panel has no git selector.
    let (mut standalone_app, _) = test_panel(0);
    paint(&mut standalone_app);
    assert!(
        !standalone_app
            .agent
            .as_ref()
            .unwrap()
            .has_git_worktree_control()
    );
    assert!(
        !standalone_app
            .agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::ToggleWorktrees))
    );

    // Non-git folder has no git selector.
    let non_git = test_temp_dir("agent-no-git-worktree");
    let mut plain_app = app_in_dir(&non_git);
    plain_app.toggle_agent();
    paint(&mut plain_app);
    assert!(!plain_app.agent.as_ref().unwrap().has_git_worktree_control());
    assert!(
        !plain_app
            .agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, Hit::ToggleWorktrees))
    );
    let _ = std::fs::remove_dir_all(&non_git);

    // Folder with .git shows the selector in the top workspace tab row.
    let git_dir = test_temp_dir("agent-with-git-worktree");
    std::fs::create_dir_all(git_dir.join(".git")).unwrap();
    std::fs::write(git_dir.join(".git/HEAD"), b"ref: refs/heads/main\n").unwrap();
    let mut app = app_in_dir(&git_dir);
    app.toggle_agent();
    let panel = app.agent.as_mut().unwrap();
    panel.width = 520.0;
    panel.opening = Some(Opening {
        request: 1,
        send: false,
        is_new: true,
    });
    let key = TurnKey {
        session: "s1".into(),
        turn: "t1".into(),
    };
    panel.event(Event::SessionOpened(
        1,
        Session {
            id: key.session.clone(),
            cwd: git_dir.clone(),
            title: "Git test".into(),
            model: None,
            effort: None,
            updated_at: None,
        },
        Vec::new(),
        None,
    ));
    panel.connection = Connection::Ready;
    panel.event(Event::TurnStarted(None, key));
    paint(&mut app);

    let panel = app.agent.as_ref().unwrap();
    assert!(panel.has_git_worktree_control());
    let wt_rect = panel
        .hits
        .iter()
        .find_map(|(r, h)| matches!(h, Hit::ToggleWorktrees).then_some(*r))
        .expect("worktree toggle button should be visible for git project");
    assert!(wt_rect.y >= app.layout.top_bar.y);
    assert!(wt_rect.bottom() <= app.layout.top_bar.bottom());
    let _ = std::fs::remove_dir_all(&git_dir);
}

#[test]
fn agent_worktree_selector_switches_the_whole_window() {
    let base = test_temp_dir("agent-wt-switch");
    std::fs::create_dir_all(base.join(".git")).unwrap();
    std::fs::write(base.join(".git/HEAD"), b"ref: refs/heads/main\n").unwrap();
    let wt_path = base.with_file_name(format!("agent-wt-switch-feat-{}", std::process::id()));
    std::fs::create_dir_all(&wt_path).unwrap();

    let mut app = app_in_dir(&base);
    app.config.git_enabled = Some(true);
    let editor_root = app.editor.root().unwrap().to_path_buf();
    app.toggle_agent();
    let panel = app.agent.as_mut().unwrap();
    panel.width = 560.0;
    panel.connection = Connection::Ready;
    panel.worktrees = vec![
        winc_editor::git::Worktree {
            path: editor_root.clone(),
            head: Some(winc_editor::git::Head::Branch("main".into())),
            oid: Some("1111111".into()),
            locked: false,
            origin: None,
            prunable: false,
        },
        winc_editor::git::Worktree {
            path: wt_path.clone(),
            head: Some(winc_editor::git::Head::Branch("feat-ui".into())),
            oid: Some("2222222".into()),
            locked: false,
            origin: None,
            prunable: false,
        },
    ];
    app.git.root = Some(editor_root.clone());
    app.git.worktrees = panel.worktrees.clone();

    // Open worktree popup via click.
    paint(&mut app);
    let toggle = app
        .agent
        .as_ref()
        .unwrap()
        .hits
        .iter()
        .find_map(|(r, h)| matches!(h, Hit::ToggleWorktrees).then_some(*r))
        .unwrap();
    assert!(app.agent_click(toggle.x + toggle.w / 2.0, toggle.y + toggle.h / 2.0));
    assert!(app.agent.as_ref().unwrap().worktree_open);
    paint(&mut app);

    let panel = app.agent.as_ref().unwrap();
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, h)| matches!(h, Hit::SelectWorktree(None)))
    );
    assert!(
        panel
            .hits
            .iter()
            .any(|(_, h)| matches!(h, Hit::CreateWorktree))
    );
    let wt_row = panel
        .hits
        .iter()
        .find_map(|(r, h)| matches!(h, Hit::SelectWorktree(Some(p)) if p == &wt_path).then_some(*r))
        .expect("linked worktree row should appear in popup");

    // Switch active pane to the linked worktree.
    assert!(app.agent_click(wt_row.x + wt_row.w / 2.0, wt_row.y + wt_row.h / 2.0));
    let panel = app.agent.as_ref().unwrap();
    assert!(!panel.worktree_open);
    assert_eq!(panel.selected_worktree, None);
    assert_eq!(panel.root.as_ref(), Some(&wt_path));
    assert!(app.agent_matches_workspace(panel));
    // The editor and Agent switch together; there is no Agent-only worktree context.
    assert_eq!(app.editor.root(), Some(wt_path.as_path()));

    // A running turn is parked, not blocked; switching back restores the original context.
    let panel = app.agent.as_mut().unwrap();
    let (provider, ..) = RecordingProvider::new();
    panel.provider = Some(Box::new(provider));
    panel.opening = Some(Opening {
        request: 1,
        send: false,
        is_new: true,
    });
    let turn = TurnKey {
        session: "active".into(),
        turn: "t1".into(),
    };
    panel.event(Event::SessionOpened(
        1,
        Session {
            id: turn.session.clone(),
            cwd: wt_path.clone(),
            title: String::new(),
            model: None,
            effort: None,
            updated_at: None,
        },
        Vec::new(),
        None,
    ));
    panel.event(Event::TurnStarted(None, turn.clone()));
    app.config.git_enabled = Some(true);
    app.git.root = Some(editor_root.clone());
    app.git.worktrees = vec![
        winc_editor::git::Worktree {
            path: editor_root.clone(),
            head: Some(winc_editor::git::Head::Branch("main".into())),
            oid: Some("1111111".into()),
            locked: false,
            origin: None,
            prunable: false,
        },
        winc_editor::git::Worktree {
            path: wt_path.clone(),
            head: Some(winc_editor::git::Head::Branch("feat-ui".into())),
            oid: Some("2222222".into()),
            locked: false,
            origin: None,
            prunable: false,
        },
    ];
    assert!(
        app.worktree_items()
            .iter()
            .any(|item| item.path == editor_root),
        "root={:?} worktrees={:?} editor={:?}",
        app.git.root,
        app.git.worktrees,
        app.editor.root()
    );
    app.choose_agent_worktree(Some(editor_root.clone()));
    assert_eq!(app.editor.root(), Some(editor_root.as_path()));
    let panel = app.agent.as_ref().unwrap();
    assert_eq!(panel.selected_worktree, None);
    assert_eq!(panel.root.as_ref(), Some(&editor_root));
    assert!(
        app.worktree_agents
            .iter()
            .find(|(root, _)| winc_editor::same_folder(root, &wt_path))
            .and_then(|(_, context)| context.primary.as_deref())
            .is_some_and(|parked| {
                parked.provider.is_some()
                    && parked
                        .conversations
                        .get(&turn.session)
                        .is_some_and(|session| session.running.is_some())
            })
    );

    // Returning restores the still-running linked-worktree Agent state.
    app.config.git_enabled = Some(true);
    app.git.root = Some(editor_root.clone());
    app.git.worktrees = vec![
        winc_editor::git::Worktree {
            path: editor_root.clone(),
            head: Some(winc_editor::git::Head::Branch("main".into())),
            oid: Some("1111111".into()),
            locked: false,
            origin: None,
            prunable: false,
        },
        winc_editor::git::Worktree {
            path: wt_path.clone(),
            head: Some(winc_editor::git::Head::Branch("feat-ui".into())),
            oid: Some("2222222".into()),
            locked: false,
            origin: None,
            prunable: false,
        },
    ];
    app.choose_agent_worktree(Some(wt_path.clone()));
    let panel = app.agent.as_ref().unwrap();
    assert_eq!(app.editor.root(), Some(wt_path.as_path()));
    assert!(panel.provider.is_some());
    assert!(
        panel
            .conversations
            .get(&turn.session)
            .is_some_and(|session| session.running.is_some())
    );
    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_dir_all(&wt_path);
}

#[test]
fn worktree_create_switches_to_new_git_worktree_while_local_turn_runs() {
    let base = test_temp_dir("agent-wt-create");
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
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    let _ = run_git(&["add", "."]);
    let commit = run_git(&["commit", "-m", "initial"]).unwrap();
    assert!(commit.status.success());

    let mut app = app_in_dir(&repo);
    app.config.git_enabled = Some(true);
    app.format = crate::app::FormatState::new(winc_editor::format::Formatter::with_vars(
        std::env::vars_os().collect(),
    ));
    let editor_root = app.editor.root().unwrap().to_path_buf();
    app.toggle_agent();
    assert!(app.agent.as_ref().unwrap().has_git_worktree_control());
    assert_eq!(app.agent.as_ref().unwrap().selected_worktree, None);

    let turn = TurnKey {
        session: "active-local".into(),
        turn: "t1".into(),
    };
    let panel = app.agent.as_mut().unwrap();
    let (provider, ..) = RecordingProvider::new();
    panel.provider = Some(Box::new(provider));
    panel.conversations.insert(
        turn.session.clone(),
        Conversation::new(Session {
            id: turn.session.clone(),
            cwd: editor_root.clone(),
            title: String::new(),
            model: None,
            effort: None,
            updated_at: None,
        }),
    );
    panel.select(turn.session.clone());
    panel.event(Event::TurnStarted(None, turn.clone()));
    panel.worktree_open = true;
    click_hit(&mut app, |hit| matches!(hit, Hit::CreateWorktree));
    let panel = app.agent.as_ref().unwrap();
    assert!(!panel.worktree_creating);
    let created = app
        .editor
        .root()
        .expect("the new worktree should become the active workspace")
        .to_path_buf();
    assert!(created.is_dir());
    assert_ne!(created, editor_root);
    assert_eq!(panel.selected_worktree, None);
    assert_eq!(panel.root.as_ref(), Some(&created));
    assert_eq!(app.editor.root(), Some(created.as_path()));
    assert!(panel.worktrees.len() >= 2);
    assert!(
        app.worktree_agents
            .get(&editor_root)
            .and_then(|context| context.primary.as_deref())
            .is_some_and(|parked| {
                parked.provider.is_some()
                    && parked
                        .conversations
                        .get(&turn.session)
                        .is_some_and(|session| session.running.as_ref() == Some(&turn))
            })
    );

    let _ = std::fs::remove_dir_all(&base);
}

type RecordedCommands = std::rc::Rc<std::cell::RefCell<Vec<(u64, Command)>>>;
type RecordedEvents = std::rc::Rc<std::cell::RefCell<Vec<Event>>>;

pub(crate) struct RecordingProvider {
    commands: RecordedCommands,
    events: RecordedEvents,
    next_id: u64,
}

impl RecordingProvider {
    pub(super) fn new() -> (Self, RecordedCommands, RecordedEvents) {
        let commands = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        (
            Self {
                commands: std::rc::Rc::clone(&commands),
                events: std::rc::Rc::clone(&events),
                next_id: 1,
            },
            commands,
            events,
        )
    }
}

impl AgentProvider for RecordingProvider {
    fn submit(&mut self, command: Command) -> Result<u64, SubmitError> {
        let id = self.next_id;
        self.next_id += 1;
        self.commands.borrow_mut().push((id, command));
        Ok(id)
    }

    fn drain(&mut self) -> Vec<Event> {
        std::mem::take(&mut *self.events.borrow_mut())
    }
}

#[test]
fn parked_agent_redraws_on_status_changes_without_animating() {
    let (mut app, turn) = test_panel(0);
    let (provider, _, events) = RecordingProvider::new();
    let panel = app.agent.as_mut().unwrap();
    panel.provider = Some(Box::new(provider));
    panel.event(Event::TurnStarted(None, turn.clone()));
    let root = PathBuf::from("parked");
    let context = app.take_agent_context();
    app.park_agent_context(root.clone(), context);

    assert!(app.animations_on());
    assert_eq!(
        app.worktree_agents[&root].state(),
        WorktreeAgentState::Running
    );
    assert!(!app.agent_animating());

    app.frame.dirty = false;
    events.borrow_mut().push(Event::Delta(
        turn.clone(),
        "item".into(),
        DeltaKind::Message,
        "Still working".into(),
    ));
    app.poll_parked_agents();
    assert_eq!(
        app.worktree_agents[&root].state(),
        WorktreeAgentState::Running
    );
    assert!(!app.frame.dirty);

    events
        .borrow_mut()
        .push(Event::TurnEnded(turn, TurnStatus::Completed));
    app.poll_parked_agents();
    assert_eq!(
        app.worktree_agents[&root].state(),
        WorktreeAgentState::Completed
    );
    assert!(app.frame.dirty);
    assert!(!app.agent_animating());
}
