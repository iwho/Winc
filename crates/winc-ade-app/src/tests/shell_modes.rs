//! 模式切换、工具栏、全屏编辑器、外部编辑器与布局测试。

use super::*;

#[test]
fn terminal_status_button_real_hit_switches_modes_and_passes_selected_cwd() {
    let mut shell = sync_test_shell();
    let bounds = Rect::new(0.0, 0.0, 1440.0, 900.0);
    let worktree = PathBuf::from("G:/repo/selected-worktree");
    shell.selected_project = Some(PathBuf::from("G:/repo"));
    shell.selected_worktree = Some(worktree.clone());
    let mut renderer =
        cpui_render::Renderer::offscreen(1440.0, 900.0, 1.0, winc_theme::DARK.frame_bg)
            .unwrap();
    let press = WindowEvent::MouseInput {
        device_id: winit::event::DeviceId::dummy(),
        state: ElementState::Pressed,
        button: MouseButton::Left,
    };
    with_test_context(|ctx| {
        for start in [
            RightPaneMode::Tools,
            RightPaneMode::BotPanel,
            RightPaneMode::Terminal,
            RightPaneMode::Review,
            RightPaneMode::FullscreenEditor,
        ] {
            shell.right_mode = start;
            shell.diff_open = start != RightPaneMode::Terminal;
            shell.focus = FocusTarget::Search;
            renderer.draw(|frame| shell.draw(ctx, frame, bounds));
            let button = shell
                .last_hits
                .iter()
                .find(|h| h.target == HitTarget::ToggleTerminal)
                .unwrap()
                .rect;
            assert!(button.x > bounds.w - 50.0);
            shell.hover = (button.x + 5.0, button.y + 5.0);
            shell.on_window_event(ctx, &press);
            assert_eq!(shell.right_mode, RightPaneMode::Terminal);
            assert_eq!(
                ctx.actions.open_terminal.take().unwrap().cwd,
                Some(worktree.clone())
            );
            let meta = shell.frame_meta(ctx.viewport);
            assert!(meta.tools_terminal_content);
            assert_eq!(shell.focus, FocusTarget::None);
            assert!(meta.ime_cursor.is_none());
            assert!(!meta.tools_shell_content);
            assert!(meta.tools_rect.is_some());
            assert!(meta.editor_rect.is_none());
            shell.on_window_event(ctx, &press);
            assert!(!shell.diff_open);
            assert!(!shell.frame_meta(ctx.viewport).tools_terminal_content);
            assert!(ctx.actions.open_terminal.is_none());
        }
        shell.on_terminal_toggled(ctx);
        shell.on_tools_tab_clicked(ctx, ShellToolsView::Search);
        assert_eq!(shell.right_mode, RightPaneMode::Tools);
        shell.on_terminal_toggled(ctx);
        shell.on_bot_tab_clicked(ctx);
        assert_eq!(shell.right_mode, RightPaneMode::Tools);
        assert!(shell.frame_meta(ctx.viewport).tools_agent_content);
        shell.on_terminal_toggled(ctx);
        shell.on_file_opened(ctx, ShellFileOpenSource::Tools);
        assert_eq!(shell.right_mode, RightPaneMode::FullscreenEditor);
        assert!(!shell.frame_meta(ctx.viewport).tools_terminal_content);
    });
}

#[test]
fn rendered_mode_button_switches_editor_and_review_back_to_same_workspace() {
    for (width, bot_context, tools_open) in [
        (1440.0, false, true),
        (1440.0, false, false),
        (1440.0, true, true),
        (640.0, false, true),
    ] {
        let mut shell = sync_test_shell();
        let worktree = PathBuf::from("/worktree");
        shell.selected_worktree = Some(worktree.clone());
        let agent_mode = if bot_context {
            let bot = BotRecord {
                id: "bot-1".into(),
                name: "Bot".into(),
                avatar: None,
                color: None,
                backend: Backend::Codex,
                workspace_dir: None,
                system_prompt: String::new(),
                memory_enabled: false,
                sessions: vec![],
                created_at: 0,
            };
            shell.active_bot_id = Some(bot.id.clone());
            shell.bot_records.push(bot);
            RightPaneMode::BotPanel
        } else {
            RightPaneMode::Tools
        };
        shell.right_mode = agent_mode;
        shell.diff_open = tools_open;
        let bounds = Rect::new(0.0, 0.0, width, 640.0);
        let mut renderer =
            cpui_render::Renderer::offscreen(width, bounds.h, 1.0, winc_theme::DARK.frame_bg)
                .expect("offscreen renderer");
        with_test_context(|ctx| {
            ctx.viewport = (width, bounds.h);
            let press = WindowEvent::MouseInput {
                device_id: winit::event::DeviceId::dummy(),
                state: ElementState::Pressed,
                button: MouseButton::Left,
            };
            let mut click_mode_button =
                |shell: &mut WincAdeShell, ctx: &mut HostContext<'_>| {
                    assert!(renderer.draw(|frame| {
                        shell.draw(ctx, frame, bounds);
                        shell.draw_overlay(ctx, frame, bounds);
                    }));
                    let meta = shell.frame_meta(ctx.viewport);
                    let button = meta.mode_switch_rect.expect("rendered mode button");
                    if let Some(editor_rect) = meta.editor_rect {
                        let header_y = editor_rect.y - 30.0;
                        assert_eq!(
                            button.y,
                            header_y + (30.0 - winc_theme::BUTTON_SMALL) * 0.5
                        );
                    } else if let Some(agent_rect) = meta.agent_rect {
                        let tab_y = agent_rect.y
                            + (winc_theme::TOP_BAR - winc_theme::BUTTON_SMALL) * 0.5;
                        assert_eq!(button.y, tab_y);
                    }
                    assert!(meta.caption_exclude_rects.contains(&button));
                    assert!(button.right() < width - ctx.controls_right_inset);
                    assert_eq!(
                        shell
                            .last_hits
                            .iter()
                            .filter(|hit| { matches!(hit.target, HitTarget::ToggleEditorMode) })
                            .count(),
                        1
                    );
                    let cursor = WindowEvent::CursorMoved {
                        device_id: winit::event::DeviceId::dummy(),
                        position: winit::dpi::PhysicalPosition::new(
                            f64::from(button.x + button.w * 0.5),
                            f64::from(button.y + button.h * 0.5),
                        ),
                    };
                    shell.on_window_event(ctx, &cursor);
                    ctx.actions.agent_action = None;
                    assert!(matches!(
                        shell.on_window_event(ctx, &press),
                        EventFlow::Handled
                    ));
                };

            click_mode_button(&mut shell, ctx);
            assert_eq!(shell.right_mode, RightPaneMode::FullscreenEditor);
            let meta = shell.frame_meta(ctx.viewport);
            assert!(meta.agent_rect.is_none());
            assert!(meta.editor_rect.is_some());
            assert_eq!(meta.tools_shell_content, bot_context);
            assert!(matches!(
                ctx.actions.agent_action,
                Some(ShellAgentAction::Blur)
            ));

            shell.on_review_empty(ctx);
            assert_eq!(shell.right_mode, RightPaneMode::FullscreenEditor);
            click_mode_button(&mut shell, ctx);
            assert_eq!(shell.right_mode, agent_mode);
            assert!(shell.frame_meta(ctx.viewport).agent_rect.is_some());
            assert!(ctx.actions.agent_action.is_none());
            assert_eq!(shell.diff_open, tools_open);

            shell.on_file_opened(ctx, ShellFileOpenSource::Agent);
            assert_eq!(shell.right_mode, RightPaneMode::Review);
            click_mode_button(&mut shell, ctx);
            assert_eq!(shell.right_mode, agent_mode);
            assert!(ctx.actions.agent_action.is_none());
            assert_eq!(shell.selected_worktree.as_ref(), Some(&worktree));
            assert_eq!(shell.active_bot_id.is_some(), bot_context);
            assert_eq!(shell.diff_open, tools_open);

            shell.on_file_opened(ctx, ShellFileOpenSource::Tools);
            assert_eq!(shell.right_mode, RightPaneMode::FullscreenEditor);
            click_mode_button(&mut shell, ctx);
            assert_eq!(shell.right_mode, agent_mode);
            assert!(ctx.actions.agent_action.is_none());
        });
    }
}

#[test]
fn fullscreen_editor_keeps_layout_and_context_tabs_through_host_callbacks() {
    let mut shell = sync_test_shell();
    shell.selected_worktree = Some(PathBuf::from("/worktree"));
    shell.last_layout.bounds = Rect::new(0.0, 0.0, 1440.0, 900.0);
    shell.bot_records.push(BotRecord {
        id: "bot-1".into(),
        name: "Bot".into(),
        avatar: None,
        color: None,
        backend: Backend::Codex,
        workspace_dir: None,
        system_prompt: String::new(),
        memory_enabled: false,
        sessions: vec![],
        created_at: 0,
    });
    with_test_context(|ctx| {
        shell.handle_hit(HitTarget::ToggleEditorMode, ctx);
        for view in [
            ShellToolsView::Files,
            ShellToolsView::Search,
            ShellToolsView::Commit,
        ] {
            shell.on_tools_collapsed(ctx);
            assert!(shell.frame_meta(ctx.viewport).tools_rect.is_none());
            shell.on_tools_tab_clicked(ctx, view);
            let meta = shell.frame_meta(ctx.viewport);
            assert!(meta.agent_rect.is_none());
            assert!(meta.editor_rect.is_some());
            assert!(meta.tools_rect.is_some());
            assert_eq!(ctx.actions.switch_tools_view, Some(view));
        }

        shell.set_active_bot_id(Some("bot-1".into()));
        shell.on_tools_tab_clicked(ctx, ShellToolsView::Search);
        shell.on_tools_collapsed(ctx);
        shell.on_bot_tab_clicked(ctx);
        let meta = shell.frame_meta(ctx.viewport);
        assert!(meta.agent_rect.is_none());
        assert!(meta.editor_rect.is_some());
        assert!(meta.tools_rect.is_some());
        assert!(meta.tools_shell_content);
        assert_eq!(shell.bot_right_tab, None);
        assert_eq!(shell.worktree_right_tab, ShellToolsView::Commit);
        shell.handle_hit(HitTarget::ToggleEditorMode, ctx);
        assert_eq!(shell.right_mode, RightPaneMode::BotPanel);
        assert!(shell.frame_meta(ctx.viewport).agent_rect.is_some());

        shell.handle_hit(HitTarget::ToggleEditorMode, ctx);
        shell.on_tools_tab_clicked(ctx, ShellToolsView::Files);
        assert_eq!(shell.right_mode, RightPaneMode::FullscreenEditor);
        shell.handle_hit(HitTarget::ToggleEditorMode, ctx);
        assert_eq!(shell.right_mode, RightPaneMode::Tools);
        assert_eq!(shell.bot_right_tab, Some(ShellToolsView::Files));
        assert_eq!(shell.worktree_right_tab, ShellToolsView::Commit);
    });
}

#[test]
fn shared_tools_real_callbacks_and_bot_details_survive_same_owner_refresh() {
    use winc_app::shell::ShellToolsView;
    let mut shell = sync_test_shell();
    shell.bot_records = vec![BotRecord {
        id: "a".into(),
        name: "Bot A".into(),
        avatar: None,
        color: None,
        backend: Backend::Antigravity,
        workspace_dir: None,
        system_prompt: String::new(),
        memory_enabled: false,
        sessions: vec![],
        created_at: 0,
    }];
    shell.set_active_bot_id(Some("a".into()));
    shell.last_layout.bounds = Rect::new(0.0, 0.0, 1440.0, 900.0);
    shell.bot_records.push(BotRecord {
        id: "a".into(),
        name: "Bot".into(),
        avatar: None,
        color: None,
        backend: Backend::Codex,
        workspace_dir: None,
        system_prompt: String::new(),
        memory_enabled: false,
        sessions: vec![],
        created_at: 0,
    });
    shell.active_bot_id = Some("a".into());
    with_test_context(|ctx| {
        for mode in [
            RightPaneMode::Tools,
            RightPaneMode::Review,
            RightPaneMode::FullscreenEditor,
            RightPaneMode::BotPanel,
            RightPaneMode::Terminal,
        ] {
            shell.right_mode = mode;
            shell.diff_open = false;
            shell.bot_panel_tab = BotPanelTab::Items;
            shell.on_bot_tab_clicked(ctx);
            assert_eq!(shell.bot_panel_tab, BotPanelTab::Overview);
            assert!(shell.diff_open);
            let meta = shell.frame_meta(ctx.viewport);
            assert!(meta.tools_shell_content);
            assert!(meta.tools_rect.is_some());
            for view in [
                ShellToolsView::Files,
                ShellToolsView::Search,
                ShellToolsView::Commit,
            ] {
                shell.on_tools_tab_clicked(ctx, view);
                assert_eq!(
                    shell.right_mode,
                    if mode == RightPaneMode::FullscreenEditor {
                        mode
                    } else {
                        RightPaneMode::Tools
                    }
                );
                assert_eq!(ctx.actions.switch_tools_view, Some(view));
                assert!(!shell.frame_meta(ctx.viewport).tools_shell_content);
                shell.on_bot_tab_clicked(ctx);
                assert_eq!(shell.bot_panel_tab, BotPanelTab::Overview);
            }
            shell.on_tools_collapsed(ctx);
            assert!(!shell.diff_open);
            assert!(shell.frame_meta(ctx.viewport).tools_rect.is_none());
        }
    });
    shell.active_bot_id = None;
    let sessions = [sample_session(
        Path::new("/home/a"),
        Some("a"),
        "s1",
        true,
        true,
        1,
    )];
    shell.follow_bot_session(&sessions);
    shell.bot_panel_tab = BotPanelTab::Files;
    shell.bot_panel_scroll = 25.0;
    shell.follow_bot_session(&sessions);
    assert_eq!(shell.bot_panel_tab, BotPanelTab::Files);
    assert_eq!(shell.bot_panel_scroll, 25.0);
    shell.set_active_bot_id(Some("b".into()));
    shell.follow_bot_session(&sessions);
    assert_eq!(
        shell.active_bot_id.as_deref(),
        Some("b"),
        "manual Bot selection must survive refresh"
    );
    let next = [sample_session(
        Path::new("/home/a"),
        Some("a"),
        "s2",
        true,
        true,
        2,
    )];
    shell.follow_bot_session(&next);
    assert_eq!(shell.active_bot_id.as_deref(), Some("a"));
    assert_eq!(shell.bot_panel_tab, BotPanelTab::Overview);
}

#[test]
fn collect_unread_inbox_ids_only_returns_unread_items() {
    use winc_ade_runtime::{InboxItem, InboxKind, InboxState};

    let inbox: Vec<_> = [
        ("unread-1", InboxState::Unread),
        ("read", InboxState::Read),
        ("archived", InboxState::Archived),
        ("unread-2", InboxState::Unread),
    ]
    .into_iter()
    .map(|(id, state)| InboxItem {
        id: id.into(),
        kind: InboxKind::TurnCompleted,
        session_id: "session".into(),
        title: String::new(),
        summary: String::new(),
        request_id: None,
        state,
        created_at: 0,
    })
    .collect();

    assert_eq!(collect_unread_inbox_ids(&inbox), ["unread-1", "unread-2"]);
    assert!(collect_unread_inbox_ids(&inbox[1..3]).is_empty());
}

#[test]
fn collect_unread_inbox_ids_empty_inbox() {
    assert!(collect_unread_inbox_ids(&[]).is_empty());
}

#[test]
fn inbox_open_marks_clicked_item_read_and_switches_to_session() {
    use winc_ade_runtime::{BotItemKind, BotItemRequest, InboxState};

    let mut shell = sync_test_shell();
    shell.runtime = RuntimeClient::start_in_process(
        RuntimeConfig {
            state_path: None,
            host_managed_dispatch: true,
        },
        || {},
    );
    for title in ["first", "second"] {
        shell
            .runtime
            .send(RuntimeCommand::CreateBotItem(BotItemRequest {
                from_bot: "dev".into(),
                to_bot: "lead".into(),
                worktree: None,
                branch: None,
                kind: BotItemKind::Plan,
                title: title.into(),
                note: "details".into(),
            }))
            .unwrap();
    }
    let until = Instant::now() + Duration::from_secs(5);
    while shell.runtime.snapshot().inbox.len() < 2 {
        assert!(Instant::now() < until, "timed out waiting for inbox items");
        std::thread::sleep(Duration::from_millis(10));
    }
    shell.snapshot = shell.runtime.snapshot();
    let target = shell.snapshot.inbox[0].clone();
    let other_id = shell.snapshot.inbox[1].id.clone();
    assert_eq!(target.state, InboxState::Unread);

    shell.view = MainView::Inbox;
    shell.main_scroll = 42.0;
    hit_action(
        &mut shell,
        HitTarget::InboxJumpSession {
            id: target.id.clone(),
            session_id: target.session_id.clone(),
        },
    );
    assert_eq!(shell.view, MainView::Session);
    assert_eq!(shell.main_scroll, 0.0);

    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let snap = shell.runtime.snapshot();
        let target_read = snap
            .inbox
            .iter()
            .any(|item| item.id == target.id && item.state == InboxState::Read);
        let other_unread = snap
            .inbox
            .iter()
            .any(|item| item.id == other_id && item.state == InboxState::Unread);
        if target_read && other_unread {
            break;
        }
        assert!(
            Instant::now() < until,
            "timed out waiting for MarkInboxRead"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    shell.runtime.shutdown();
}


#[test]
fn bot_and_ordinary_session_actions_keep_identity_and_directory_separate() {
    let mut shell = sync_test_shell();
    let project = PathBuf::from("G:/code/Winc");
    shell.selected_project = Some(project.clone());
    shell.bot_records = vec![BotRecord {
        id: "bot-2".into(),
        name: "Bot 2".into(),
        avatar: None,
        color: None,
        backend: Backend::Antigravity,
        workspace_dir: None,
        system_prompt: "private persona".into(),
        memory_enabled: true,
        sessions: vec![],
        created_at: 0,
    }];
    let home =
        BotHomePaths::from_record(&shell.active_bots_root(), &shell.bot_records[0]).working_dir;
    for hit in [
        HitTarget::OpenBot("bot-2".into()),
        HitTarget::AddBotSession("bot-2".into()),
    ] {
        let action = hit_action(&mut shell, hit).unwrap();
        assert!(matches!(action, ShellAgentAction::NewSession {
            path, bot_id: Some(id), system_prompt: Some(prompt), ..
        } if path == home && id == "bot-2" && prompt.contains("private persona")));

        let action = hit_action(
            &mut shell,
            HitTarget::NewSessionWithBackend(Backend::Antigravity),
        )
        .unwrap();
        assert!(matches!(action, ShellAgentAction::NewSession {
            path, bot_id: None, system_prompt: None, restore, ..
        } if path == project && restore.is_empty()));
        assert_eq!(shell.active_bot_id, None);
        assert_eq!(shell.selected_worktree.as_ref(), Some(&project));
    }
    let repo = shell.active_bots_root().join("repo");
    shell.bot_records[0].workspace_dir = Some(repo.clone());
    shell.bots = shell
        .bot_records
        .iter()
        .map(bot_entry_from_record)
        .collect();
    assert!(shell.bots[0].has_repository);
    let action = hit_action(&mut shell, HitTarget::AddBotSession("bot-2".into())).unwrap();
    assert!(matches!(action, ShellAgentAction::NewSession {
        path, system_prompt: Some(prompt), ..
    } if path == repo && prompt.contains("private persona")));
    assert_eq!(
        shell.bot_mentions()[0].workspace_binding,
        Some((repo, home.clone()))
    );
    hit_action(&mut shell, HitTarget::EditBot("bot-2".into()));
    hit_action(&mut shell, HitTarget::ClearBotFolder);
    assert!(shell.bot_records[0].workspace_dir.is_some());
    hit_action(&mut shell, HitTarget::ConfirmCreateBot);
    assert!(!shell.bots[0].has_repository);
    assert!(shell.bot_mentions()[0].workspace_binding.is_none());
    shell.selected_worktree = Some(home.clone());
    let action = shell_action(&mut shell, |shell, ctx| shell.on_resumed(ctx)).unwrap();
    assert!(matches!(action, ShellAgentAction::NewSession {
        path, bot_id: Some(id), ..
    } if path == home && id == "bot-2"));

    shell.saved_agent_tabs.push(SavedAgentTab {
        bot_id: Some("bot-2".into()),
        worktree: home.clone(),
        backend: Backend::Antigravity,
        session_id: "saved-bot".into(),
        title: "Bot".into(),
        active: true,
        order: 1,
    });
    shell.restored_scopes.remove(&(home.clone(), Some("bot-2".into())));
    let action = hit_action(&mut shell, HitTarget::OpenBot("bot-2".into())).unwrap();
    assert!(
        matches!(action, ShellAgentAction::RestoreTabs { bot_id: Some(id), path, tabs }
        if id == "bot-2" && path == home && tabs.len() == 1 && tabs[0].bot_id.as_deref() == Some("bot-2"))
    );
    let mut legacy = shell.saved_agent_tabs[0].clone();
    legacy.bot_id = None;
    legacy.session_id = "legacy-untagged".into();
    shell.saved_agent_tabs.push(legacy);
    shell.restored_scopes.remove(&(home.clone(), Some("bot-2".into())));
    assert_eq!(shell.take_saved_tabs(&home, Some("bot-2")).len(), 1);
    assert_eq!(shell.saved_agent_tabs.len(), 2, "leave saved data intact");
    assert!(
        hit_action(
            &mut shell,
            HitTarget::SelectAgentSession {
                worktree: home.clone(),
                backend_key: "antigravity".into(),
                session_id: "legacy-untagged".into(),
            }
        )
        .is_none()
    );

    let linked = PathBuf::from("G:/code/Winc.worktrees/ordinary");
    shell
        .visible_worktrees
        .insert(project.clone(), vec![linked.clone()]);
    shell.selected_worktree = Some(linked.clone());
    assert!(
        matches!(hit_action(&mut shell, HitTarget::NewSessionWithBackend(Backend::Codex)),
        Some(ShellAgentAction::NewSession { path, bot_id: None, .. }) if path == linked)
    );
    assert!(matches!(shell.open_or_restore_worktree(project.clone()),
        ShellAgentAction::OpenWorktree { path, system_prompt: None, .. } if path == project));
    assert!(
        hit_action(
            &mut shell,
            HitTarget::NewSessionInWorktreeWithBackend {
                repo: project.clone(),
                worktree: home.clone(),
                backend: Backend::Codex,
            }
        )
        .is_none()
    );
    assert!(hit_action(&mut shell, HitTarget::SelectWorktree(project, home)).is_none());
}


#[test]
fn worktree_agent_tab_opens_event_stream_and_switches_back_to_tools() {
    let mut shell = sync_test_shell();
    shell.bot_records = vec![BotRecord {
        id: "a".into(),
        name: "Bot A".into(),
        avatar: None,
        color: None,
        backend: Backend::Antigravity,
        workspace_dir: None,
        system_prompt: String::new(),
        memory_enabled: false,
        sessions: vec![],
        created_at: 0,
    }];
    shell.set_active_bot_id(None);
    shell.last_layout.bounds = Rect::new(0.0, 0.0, 1440.0, 900.0);
    with_test_context(|ctx| {
        shell.diff_open = false;
        shell.on_bot_tab_clicked(ctx);
        assert!(shell.diff_open);
        assert_eq!(shell.right_mode, RightPaneMode::Tools);
        assert!(shell.worktree_agent_tab);
        let meta = shell.frame_meta(ctx.viewport);
        assert!(meta.tools_agent_content);
        assert!(!meta.tools_shell_content);
        assert!(meta.tools_rect.is_some());

        // Opening a file from the event stream enters editor mode without switching back to Files.
        shell.on_file_opened(ctx, ShellFileOpenSource::Tools);
        assert_eq!(shell.right_mode, RightPaneMode::FullscreenEditor);
        assert!(shell.frame_meta(ctx.viewport).tools_agent_content);

        // Switching to a left-group tool tab clears the agent event stream flag.
        shell.on_tools_tab_clicked(ctx, ShellToolsView::Commit);
        assert!(!shell.worktree_agent_tab);
        assert!(!shell.frame_meta(ctx.viewport).tools_agent_content);
        assert_eq!(ctx.actions.switch_tools_view, Some(ShellToolsView::Commit));

        // Re-open agent event stream, switch to Bot context, then back to Workspace.
        shell.on_bot_tab_clicked(ctx);
        assert!(shell.frame_meta(ctx.viewport).tools_agent_content);
        shell.set_active_bot_id(Some("a".to_owned()));
        let bot_meta = shell.frame_meta(ctx.viewport);
        assert!(!bot_meta.tools_agent_content);
        assert!(bot_meta.tools_bot_context);
        shell.set_active_bot_id(None);
        assert!(shell.frame_meta(ctx.viewport).tools_agent_content);
        assert_eq!(shell.pending_right_tab_sync, None);
    });
}

#[test]
fn bot_tab_callback_selection_opens_from_every_right_mode_and_is_idempotent() {
    for initial in [
        RightPaneMode::Tools,
        RightPaneMode::Review,
        RightPaneMode::FullscreenEditor,
        RightPaneMode::BotPanel,
        RightPaneMode::Terminal,
    ] {
        for initially_open in [false, true] {
            let mut mode = initial;
            let mut open = initially_open;
            let mut actions = winc_app::shell::HostActions::default();
            for _ in 0..2 {
                select_right_tab(&mut mode, &mut open, None, &mut actions);
                let expected = if initial == RightPaneMode::FullscreenEditor {
                    initial
                } else {
                    RightPaneMode::BotPanel
                };
                assert_eq!(mode, expected);
                assert!(open);
                assert!(actions.request_redraw);
                assert_eq!(actions.switch_tools_view, None);
                actions.request_redraw = false;
            }
        }
    }
}

#[test]
fn select_tools_view_returns_to_each_classic_tab_and_keeps_pane_open() {
    use winc_app::shell::{HostActions, ShellToolsView};
    for view in [
        ShellToolsView::Files,
        ShellToolsView::Search,
        ShellToolsView::Commit,
    ] {
        for initially_open in [false, true] {
            let mut mode = RightPaneMode::BotPanel;
            let mut open = initially_open;
            let mut actions = HostActions::default();
            select_right_tab(&mut mode, &mut open, Some(view), &mut actions);
            assert_eq!(mode, RightPaneMode::Tools);
            assert!(open);
            assert!(actions.request_redraw);
            assert_eq!(actions.switch_tools_view, Some(view));
            select_right_tab(&mut mode, &mut open, None, &mut actions);
            assert_eq!(mode, RightPaneMode::BotPanel);
            assert_eq!(actions.switch_tools_view, None);
        }
    }
}

#[test]
fn sync_bots_from_root_discovers_and_rebuilds_without_overwriting_local_workspace() {
    let root = std::env::temp_dir().join(format!(
        "ade-bots-sync-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(root.join("bot-1")).unwrap();
    std::fs::create_dir_all(root.join("bot-2")).unwrap();
    let raw = r#"{"id":"bot-1","name":"Shared","agent":"codex","workingDir":"missing-shared-workspace"}"#;
    std::fs::write(root.join("bot-1/bot.json"), raw).unwrap();
    std::fs::write(root.join("bot-2/bot.json"), r#"{"id":"bot-2","name":"New","agent":"codex","workingDir":"missing-other-machine-workspace"}"#).unwrap();
    let mut local = winc_ade_runtime::parse_bot_json(raw).unwrap();
    let local_workspace = root.join("local-workspace");
    local.workspace_dir = Some(local_workspace.clone());
    let (records, errors) = sync_bot_records_from_root(&root, &[local]);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(records.len(), 2);
    assert_eq!(
        records
            .iter()
            .find(|b| b.id == "bot-1")
            .unwrap()
            .workspace_dir
            .as_ref(),
        Some(&local_workspace)
    );
    assert!(
        records
            .iter()
            .find(|b| b.id == "bot-2")
            .unwrap()
            .workspace_dir
            .is_none()
    );
    assert!(root.join(".gitignore").is_file());
    for rec in &records {
        let paths = BotHomePaths::from_record(&root, rec);
        assert!(paths.agents_md.is_file());
        assert!(paths.claude_md.is_file());
        assert!(paths.home_dir.join(".agents/skills").exists());
        assert!(paths.home_dir.join(".claude/skills").exists());
    }
    assert_eq!(sync_bot_records_from_root(&root, &records).0, records);
    let absent = root.join("absent");
    assert!(sync_bot_records_from_root(&absent, &[]).0.is_empty());
    assert!(!absent.exists());
    std::fs::remove_dir_all(root).unwrap();
}


#[test]
fn shell_options_isolate_from_classic_winc() {
    let opts = shell_options();
    assert_eq!(opts.title, "Krabo");
    assert_eq!(opts.title, APP_TITLE);
    assert_eq!(opts.app_id.as_deref(), Some(APP_USER_MODEL_ID));
    assert!(matches!(
        opts.instance_name.as_deref(),
        Some(INSTANCE_NAME | KRABO_INSTANCE_NAME)
    ));
    assert!(opts.skip_classic_restore);
}

#[test]
fn shell_options_display_krabo_and_preserve_instance_locks() {
    assert_eq!(APP_TITLE, "Krabo");
    assert_eq!(KRABO_APP_TITLE, APP_TITLE);

    let legacy_opts = shell_options_for_executable(Some("winc-ade"));
    assert_eq!(legacy_opts.title, "Krabo");
    assert_eq!(legacy_opts.instance_name.as_deref(), Some(INSTANCE_NAME));
    assert_eq!(legacy_opts.app_id.as_deref(), Some(APP_USER_MODEL_ID));
    assert!(legacy_opts.skip_classic_restore);

    for stem in ["krabo", "KRABO", "Krabo"] {
        let krabo_opts = shell_options_for_executable(Some(stem));
        assert_eq!(krabo_opts.title, "Krabo");
        assert_eq!(
            krabo_opts.instance_name.as_deref(),
            Some(KRABO_INSTANCE_NAME)
        );
        assert_eq!(krabo_opts.app_id.as_deref(), Some(APP_USER_MODEL_ID));
        assert!(krabo_opts.skip_classic_restore);
    }

    let none_opts = shell_options_for_executable(None);
    assert_eq!(none_opts.title, "Krabo");
    assert_eq!(none_opts.instance_name.as_deref(), Some(INSTANCE_NAME));
    assert_eq!(none_opts.app_id.as_deref(), Some(APP_USER_MODEL_ID));
    assert!(none_opts.skip_classic_restore);
}

#[test]
fn layout_collapses_diff_drawer_on_narrow_windows() {
    let wide = AdeLayout::compute(Rect::new(0.0, 0.0, 1280.0, 800.0), true);
    let diff = wide.diff.expect("wide window should show diff island");
    assert_eq!(wide.status_bar.h, winc_theme::STATUS_HEIGHT);
    assert_eq!(wide.nav.y, winc_theme::ISLAND_MARGIN);
    assert_eq!(wide.main.y, wide.nav.y);
    assert_eq!(diff.y, wide.nav.y);
    assert!(wide.main.x > wide.nav.right());
    assert!(diff.x > wide.main.right());
    assert!((wide.status_bar.y - wide.nav.bottom()).abs() < 0.01);

    let narrow = AdeLayout::compute(Rect::new(0.0, 0.0, 740.0, 600.0), true);
    assert!(narrow.diff.is_none());
    assert!((narrow.main.right() + winc_theme::ISLAND_MARGIN - 740.0).abs() < 0.01);

    let closed = AdeLayout::compute(Rect::new(0.0, 0.0, 1280.0, 800.0), false);
    assert!(closed.diff.is_none());
}

#[test]
fn right_pane_modes_and_default_ratios() {
    let bounds = Rect::new(0.0, 0.0, 1920.0, 1080.0);
    let tools = AdeLayout::compute_with_mode(bounds, true, RightPaneMode::Tools, None, None);
    assert!(tools.main_visible);
    assert!(tools.review.is_none());
    let tools_r = tools.diff.expect("tools mode shows right tools pane");
    // 默认比例 15% : 70% : 15%（允许 ISLAND_GAP 微差）。
    let total = tools.nav.w + tools.main.w + tools_r.w;
    assert!((tools.nav.w / total - 0.15).abs() < 0.01);
    assert!((tools.main.w / total - 0.70).abs() < 0.01);
    assert!((tools_r.w / total - 0.15).abs() < 0.01);

    // 自定义比例在窗口缩放后保持一致。
    let custom = AdeLayout::compute_with_mode(
        Rect::new(0.0, 0.0, 2200.0, 1080.0),
        true,
        RightPaneMode::Tools,
        Some(0.18),
        Some(0.22),
    );
    let custom_r = custom.diff.expect("custom tools pane");
    let custom_total = custom.nav.w + custom.main.w + custom_r.w;
    assert!((custom.nav.w / custom_total - 0.18).abs() < 0.01);
    assert!((custom_r.w / custom_total - 0.22).abs() < 0.01);

    let review =
        AdeLayout::compute_with_mode(bounds, true, RightPaneMode::Review, None, Some(0.22));
    assert!(review.main_visible);
    let rev_r = review.review.expect("review mode shows review pane");
    assert!(review.diff.is_none());
    // 审阅区默认与主工作区平分导航栏右侧空间（忽略常驻 right_ratio）。
    assert!((review.main.w - rev_r.w).abs() < 0.5);

    let restored =
        AdeLayout::compute_with_mode(bounds, true, RightPaneMode::Tools, None, Some(0.22));
    let restored_r = restored.diff.expect("closing review restores tools pane");
    let restored_total = restored.nav.w + restored.main.w + restored_r.w;
    assert!((restored_r.w / restored_total - 0.22).abs() < 0.01);

    let dragged_review = AdeLayout::compute_with_review_ratio(
        bounds,
        true,
        RightPaneMode::Review,
        None,
        Some(0.22),
        Some(0.35),
    );
    let dragged_r = dragged_review.review.expect("custom review split");
    let usable = dragged_review.main.w + dragged_r.w;
    assert!((dragged_r.w / usable - 0.35).abs() < 0.01);

    let full =
        AdeLayout::compute_with_mode(bounds, true, RightPaneMode::FullscreenEditor, None, None);
    assert!(!full.main_visible);
    assert!(full.review.is_some());
    assert!(full.diff.is_some());
}

#[test]
fn bottom_cut_shrinks_all_top_cards_above_status_bar() {
    let bounds = Rect::new(0.0, 0.0, 1440.0, 900.0);
    let base = AdeLayout::compute_with_bottom_cut(
        bounds,
        true,
        RightPaneMode::Tools,
        None,
        None,
        None,
        0.0,
    );
    let cut = 346.0;
    let docked = AdeLayout::compute_with_bottom_cut(
        bounds,
        true,
        RightPaneMode::Tools,
        None,
        None,
        None,
        cut,
    );
    assert_eq!(docked.status_bar, base.status_bar);
    assert!((base.nav.h - docked.nav.h - cut).abs() < 0.01);
    assert!((base.main.h - docked.main.h - cut).abs() < 0.01);
    let base_tools = base.diff.expect("base tools");
    let docked_tools = docked.diff.expect("docked tools");
    assert!((base_tools.h - docked_tools.h - cut).abs() < 0.01);
    assert!((docked.status_bar.y - docked.main.bottom() - cut).abs() < 0.01);
}

#[test]
fn proxy_status_icon_appears_right_of_settings_when_enabled() {
    let mut shell = sync_test_shell();
    let bounds = Rect::new(0.0, 0.0, 1440.0, 900.0);
    let mut renderer =
        cpui_render::Renderer::offscreen(1440.0, 900.0, 1.0, winc_theme::DARK.frame_bg)
            .unwrap();
    let press = WindowEvent::MouseInput {
        device_id: winit::event::DeviceId::dummy(),
        state: ElementState::Pressed,
        button: MouseButton::Left,
    };

    with_test_context(|ctx| {
        ctx.proxy = None;
        renderer.draw(|frame| shell.draw(ctx, frame, bounds));
        assert!(shell.last_proxy_status_rect.is_none());
        assert!(
            !shell
                .last_hits
                .iter()
                .any(|h| h.target == HitTarget::ToggleProxyMenu)
        );
        assert!(shell.frame_meta((1440.0, 900.0)).proxy_status_rect.is_none());

        for status in [
            winc_app::shell::ShellProxyStatus::DefaultNetwork,
            winc_app::shell::ShellProxyStatus::Connected,
            winc_app::shell::ShellProxyStatus::Connecting,
            winc_app::shell::ShellProxyStatus::Failed,
            winc_app::shell::ShellProxyStatus::Stopped,
            winc_app::shell::ShellProxyStatus::Active,
        ] {
            ctx.proxy = Some(status);
            renderer.draw(|frame| shell.draw(ctx, frame, bounds));
            let gear = shell
                .last_hits
                .iter()
                .find(|h| h.target == HitTarget::OpenSettings)
                .expect("settings button")
                .rect;
            let proxy = shell
                .last_hits
                .iter()
                .find(|h| h.target == HitTarget::ToggleProxyMenu)
                .expect("proxy status icon")
                .rect;
            assert!(proxy.x > gear.right());
            assert!((proxy.y - gear.y).abs() < 0.01);
            assert_eq!(shell.last_proxy_status_rect, Some(proxy));
            assert_eq!(
                shell.frame_meta((1440.0, 900.0)).proxy_status_rect,
                Some(proxy)
            );
        }

        let proxy = shell.last_proxy_status_rect.expect("proxy rect");
        shell.hover = (proxy.x + proxy.w * 0.5, proxy.y + proxy.h * 0.5);
        ctx.actions.toggle_proxy_menu = None;
        assert_eq!(shell.on_window_event(ctx, &press), EventFlow::Handled);
        assert_eq!(ctx.actions.toggle_proxy_menu, Some(proxy));
    });
}

#[test]
fn hit_test_prefers_last_registered_overlay_region() {
    let regions = vec![
        HitRegion {
            rect: Rect::new(0.0, 0.0, 200.0, 30.0),
            target: HitTarget::ToggleProject(PathBuf::from("/repo")),
        },
        HitRegion {
            rect: Rect::new(170.0, 5.0, 20.0, 20.0),
            target: HitTarget::RefreshWorktrees(PathBuf::from("/repo")),
        },
    ];
    assert_eq!(
        layout::hit_test(&regions, 20.0, 15.0),
        Some(HitTarget::ToggleProject(PathBuf::from("/repo")))
    );
    assert_eq!(
        layout::hit_test(&regions, 180.0, 15.0),
        Some(HitTarget::RefreshWorktrees(PathBuf::from("/repo")))
    );
    assert_eq!(layout::hit_test(&regions, 250.0, 15.0), None);
}


#[test]
fn external_editor_layout_occupies_full_main_workspace_without_agent_or_tools() {
    let bounds = Rect::new(0.0, 0.0, 1440.0, 900.0);
    let layout = AdeLayout::compute_with_mode(
        bounds,
        true,
        RightPaneMode::ExternalEditor,
        None,
        Some(0.22),
    );
    assert!(!layout.main_visible);
    assert!(layout.diff.is_none());
    assert!(layout.diff_divider.is_none());
    let editor = layout
        .review
        .expect("external editor should occupy main workspace");
    assert!((editor.x - (layout.nav.right() + winc_theme::ISLAND_GAP)).abs() < 0.5);
    assert!((editor.right() - (bounds.right() - winc_theme::ISLAND_MARGIN)).abs() < 0.5);
}

#[test]
fn external_workspace_adds_dedups_syncs_and_exits_cleanly() {
    let mut shell = sync_test_shell();
    let file_a = PathBuf::from("C:/temp/notes.md");
    let file_b = PathBuf::from("C:/temp/script.py");

    with_test_context(|ctx| {
        shell.on_external_files_opened(ctx, &[file_a.clone(), file_b.clone(), file_a.clone()]);
        assert_eq!(shell.right_mode, RightPaneMode::ExternalEditor);
        assert!(shell.last_agent_rect.is_none());
        assert!(shell.last_tools_rect.is_none());
        assert!(shell.last_editor_rect.is_some());
        assert_eq!(ctx.actions.agent_action, Some(ShellAgentAction::Blur));
        let ws = shell
            .external_workspace
            .as_ref()
            .expect("temp workspace created");
        assert_eq!(ws.files, vec![file_a.clone(), file_b.clone()]);
        assert_eq!(ws.active_file.as_ref(), Some(&file_a));
    });

    // 模拟宿主关闭一个外部标签后同步列表。
    with_test_context(|ctx| {
        shell.on_external_files_synced(ctx, std::slice::from_ref(&file_b));
        let ws = shell.external_workspace.as_ref().expect("still has file_b");
        assert_eq!(ws.files, vec![file_b.clone()]);
        assert_eq!(ws.active_file.as_ref(), Some(&file_b));
    });

    // 顶部返回按钮退出纯编辑器模式但保留临时项目以便再切回。
    with_test_context(|ctx| {
        shell.handle_hit(HitTarget::ToggleEditorMode, ctx);
        assert_eq!(shell.right_mode, RightPaneMode::Tools);
        assert!(shell.external_workspace.is_some());
        assert_eq!(
            ctx.actions.external_action,
            Some(ShellExternalAction::Leave { discard: false })
        );
    });

    // 再次点击左栏临时项目回到纯编辑器模式。
    with_test_context(|ctx| {
        shell.handle_hit(HitTarget::SelectExternalWorkspace, ctx);
        assert_eq!(shell.right_mode, RightPaneMode::ExternalEditor);
        assert_eq!(
            ctx.actions.external_action,
            Some(ShellExternalAction::Activate)
        );
    });

    // 最后一个标签关闭后自动清空临时项目并退出。
    with_test_context(|ctx| {
        shell.on_external_files_synced(ctx, &[]);
        shell.on_review_empty(ctx);
        assert!(shell.external_workspace.is_none());
        assert_eq!(shell.right_mode, RightPaneMode::Tools);
        assert_eq!(
            ctx.actions.external_action,
            Some(ShellExternalAction::Leave { discard: true })
        );
    });
}

#[test]
fn external_launch_on_resumed_skips_auto_mounting_agent_until_exit() {
    let project = PathBuf::from("G:/code/sample-repo");
    let file = PathBuf::from("C:/temp/readme.md");
    let mut shell = sync_test_shell();
    shell.selected_project = Some(project.clone());
    shell.selected_worktree = Some(project.clone());

    with_test_context(|ctx| {
        shell.on_external_files_opened(ctx, std::slice::from_ref(&file));
    });
    with_test_context(|ctx| {
        shell.on_resumed(ctx);
        assert_eq!(shell.right_mode, RightPaneMode::ExternalEditor);
        assert!(shell.pending_worktree_mount);
        assert!(ctx.actions.agent_action.is_none());
    });

    // 退出纯编辑器模式后补挂载原工作树。
    with_test_context(|ctx| {
        shell.handle_hit(HitTarget::ToggleEditorMode, ctx);
        assert_eq!(shell.right_mode, RightPaneMode::Tools);
        assert!(!shell.pending_worktree_mount);
        assert!(matches!(
            &ctx.actions.agent_action,
            Some(ShellAgentAction::OpenWorktree { path, .. }) if *path == project
        ));
    });
}

#[test]
fn selecting_worktree_exits_external_editor_mode_while_preserving_temp_workspace() {
    let project = PathBuf::from("G:/code/sample-repo");
    let file = PathBuf::from("C:/temp/scratch.txt");
    let mut shell = sync_test_shell();
    shell
        .snapshot
        .projects
        .push(winc_ade_runtime::ProjectRecord {
            root: project.clone(),
            name: "sample-repo".to_owned(),
            last_opened_at: 0,
            color: None,
            backend: None,
        });
    with_test_context(|ctx| {
        shell.on_external_files_opened(ctx, std::slice::from_ref(&file));
        assert_eq!(shell.right_mode, RightPaneMode::ExternalEditor);
    });
    with_test_context(|ctx| {
        shell.handle_hit(
            HitTarget::SelectWorktree(project.clone(), project.clone()),
            ctx,
        );
        assert_eq!(shell.right_mode, RightPaneMode::Tools);
        assert!(shell.external_workspace.is_some());
        assert!(matches!(
            &ctx.actions.agent_action,
            Some(ShellAgentAction::OpenWorktree { path, .. }) if *path == project
        ));
    });
}
