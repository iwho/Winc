//! 未读/收件箱、Bot 与工作区会话隔离、工作树刷新与自动展开测试。

use super::*;

#[test]
fn background_completion_stays_until_visited_and_rearms() {
    let path = Path::new("repo");
    let done = Instant::now();
    let mut seen = BTreeMap::new();
    let mut tabs = [ShellAgentSession {
        worktree: path.to_owned(),
        bot_id: None,
        dispatch_id: None,
        backend_key: "codex",
        id: "thread".into(),
        title: String::new(),
        active: false,
        selected_in_worktree: false,
        running: false,
        waiting: false,
        failed: false,
        error_code: None,
        retry_at: None,
        order: 1,
        completed_at: None,
    }];
    assert!(unread_worktrees(&mut seen, &tabs, None).is_empty());
    tabs[0].completed_at = Some(done);
    assert!(unread_worktrees(&mut seen, &tabs, None).contains(path));
    assert!(unread_worktrees(&mut seen, &tabs, Some(Path::new("other"))).contains(path));
    tabs[0].active = true;
    assert!(unread_worktrees(&mut seen, &tabs, Some(path)).is_empty());
    tabs[0].active = false;
    assert!(unread_worktrees(&mut seen, &tabs, None).is_empty());
    tabs[0].completed_at = Some(done + Duration::from_secs(1));
    assert!(unread_worktrees(&mut seen, &tabs, None).contains(path));
    // Viewing one tab must not clear an older completion in another tab.
    let mut siblings = vec![tabs[0].clone(), tabs[0].clone()];
    siblings[0].active = true;
    siblings[1].id = "other-thread".into();
    siblings[1].completed_at = Some(done);
    assert!(unread_worktrees(&mut seen, &siblings, Some(path)).contains(path));
    siblings[0].active = false;
    siblings[1].active = true;
    assert!(unread_worktrees(&mut seen, &siblings, Some(path)).is_empty());
    tabs[0].bot_id = Some("bot".into());
    assert!(unread_worktrees(&mut seen, &tabs, None).is_empty());
}

#[test]
fn bot_completion_stays_until_visited_and_rearms() {
    let done = Instant::now();
    let mut seen = BTreeMap::new();
    let mut tabs = [ShellAgentSession {
        worktree: PathBuf::from("shared"),
        bot_id: None,
        dispatch_id: None,
        backend_key: "codex",
        id: "thread".into(),
        title: String::new(),
        active: false,
        selected_in_worktree: false,
        running: false,
        waiting: false,
        failed: false,
        error_code: None,
        retry_at: None,
        order: 1,
        completed_at: Some(done),
    }];
    // 普通 worktree 会话（bot_id: None）不进入 unread_bots
    assert!(unread_bots(&mut seen, &tabs, None).is_empty());

    // 非活跃 Bot 完成进入未读
    tabs[0].bot_id = Some("bot-1".into());
    assert!(unread_bots(&mut seen, &tabs, None).contains("bot-1"));
    // 切换到其他 Bot 仍保持未读
    assert!(unread_bots(&mut seen, &tabs, Some("bot-2")).contains("bot-1"));
    // 切到该 Bot 清除未读
    tabs[0].active = true;
    assert!(unread_bots(&mut seen, &tabs, Some("bot-1")).is_empty());
    tabs[0].active = false;
    assert!(unread_bots(&mut seen, &tabs, None).is_empty());
    // 再次有更新的 completed_at 重新进入未读
    tabs[0].completed_at = Some(done + Duration::from_secs(1));
    assert!(unread_bots(&mut seen, &tabs, None).contains("bot-1"));
    let mut siblings = vec![tabs[0].clone(), tabs[0].clone()];
    siblings[0].active = true;
    siblings[1].id = "other-thread".into();
    siblings[1].completed_at = Some(done);
    assert!(unread_bots(&mut seen, &siblings, Some("bot-1")).contains("bot-1"));
    siblings[0].active = false;
    siblings[1].active = true;
    assert!(unread_bots(&mut seen, &siblings, Some("bot-1")).is_empty());
}


#[test]
fn navigation_remembers_each_selection_when_bots_and_worktree_share_a_path() {
    let mut shell = sync_test_shell();
    let path = PathBuf::from("/shared-worktree");
    let mut sessions = [
        sample_session(&path, None, "worktree-old", true, true, 1),
        sample_session(&path, None, "worktree-new", false, false, 2),
        sample_session(&path, Some("a"), "a-old", false, false, 3),
        sample_session(&path, Some("a"), "a-new", false, false, 4),
        sample_session(&path, Some("b"), "b-old", false, false, 5),
        sample_session(&path, Some("b"), "b-new", false, false, 6),
    ]
    .to_vec();
    let select = |id: &str| HitTarget::SelectAgentSession {
        worktree: path.clone(),
        backend_key: "codex".into(),
        session_id: id.into(),
    };
    let open_bot = |id: &str| HitTarget::OpenBot(id.into());
    let open_worktree = || HitTarget::SelectWorktree(path.clone(), path.clone());
    for (hit, expected) in [
        (select("a-old"), "a-old"),
        (open_worktree(), "worktree-old"),
        (open_bot("a"), "a-old"),
        (select("b-old"), "b-old"),
        (open_bot("a"), "a-old"),
        (open_bot("b"), "b-old"),
        (open_worktree(), "worktree-old"),
    ] {
        let action = shell_action_with_sessions(&mut shell, &sessions, |shell, ctx| {
            shell.handle_hit(hit, ctx)
        });
        let expected_bot = sessions
            .iter()
            .find(|s| s.id == expected)
            .and_then(|s| s.bot_id.as_deref());
        assert!(
            matches!(&action, Some(ShellAgentAction::OpenSession {
                bot_id, path: opened_path, backend_key, session_id,
            }) if bot_id.as_deref() == expected_bot && opened_path == &path && backend_key == "codex" && session_id == expected),
            "expected to open {expected}, got {action:?}",
        );
        // The host exposes only one selected tab for this path.
        for session in &mut sessions {
            session.active = session.id == expected;
            session.selected_in_worktree = session.active;
        }
        shell.sync_agent_tabs(&sessions);
    }

    let close = HitTarget::CloseAgentSession {
        worktree: path.clone(),
        backend_key: "codex".into(),
        session_id: "a-old".into(),
    };
    assert!(matches!(
        shell_action_with_sessions(&mut shell, &sessions, |shell, ctx| {
            shell.handle_hit(close, ctx)
        }),
        Some(ShellAgentAction::CloseSession { session_id, .. }) if session_id == "a-old"
    ));
    sessions.retain(|s| s.id != "a-old");
    assert!(matches!(
        shell_action_with_sessions(&mut shell, &sessions, |shell, ctx| {
            shell.handle_hit(open_bot("a"), ctx)
        }),
        Some(ShellAgentAction::OpenSession { session_id, .. }) if session_id == "a-new"
    ));

    let dispatch_worktree = PathBuf::from("/dispatch-worktree");
    shell.dispatch_source_tabs.insert(
        dispatch_worktree.clone(),
        DispatchSourceTab {
            bot_id: "b".into(),
            worktree: path,
            backend_key: "codex".into(),
            session_id: "b-new".into(),
        },
    );
    assert!(matches!(
        shell_action_with_sessions(&mut shell, &sessions, |shell, ctx| {
            shell.handle_hit(HitTarget::OpenDispatchBot {
                bot_id: "b".into(),
                worktree: dispatch_worktree,
            }, ctx)
        }),
        Some(ShellAgentAction::OpenSession { session_id, .. }) if session_id == "b-new"
    ));
}

#[test]
fn bot_navigation_selects_the_saved_tab_when_the_path_needs_restoring() {
    let mut shell = sync_test_shell();
    let path = PathBuf::from("/unvisited-worktree");
    let saved = [
        sample_session(&path, Some("a"), "a-old", false, true, 1),
        sample_session(&path, Some("a"), "a-new", false, false, 2),
        sample_session(&path, Some("b"), "b-new", false, false, 3),
        sample_session(&path, None, "ordinary", false, false, 4),
    ];
    shell.saved_agent_tabs =
        compute_next_saved_tabs(&saved, &[], &mut BTreeSet::new(), &mut BTreeSet::new());

    let action = hit_action(&mut shell, HitTarget::OpenBot("a".into()));
    let Some(ShellAgentAction::RestoreTabs {
        bot_id: opened_bot,
        path: opened_path,
        tabs,
    }) = action
    else {
        panic!("expected to restore tabs, got {action:?}");
    };
    assert_eq!(opened_bot.as_deref(), Some("a"));
    assert_eq!(opened_path, path);
    assert_eq!(tabs.len(), 2);
    assert!(tabs.iter().all(|tab| tab.bot_id.as_deref() == Some("a")));
    let active: Vec<_> = tabs.iter().filter(|tab| tab.active).collect();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].bot_id.as_deref(), Some("a"));
    assert_eq!(active[0].backend_key, "codex");
    assert_eq!(active[0].session_id, "a-old");

    // Opening the ordinary workspace at the same path restores only ordinary tabs.
    let ws_action = shell.open_or_restore_worktree(path.clone());
    let ShellAgentAction::RestoreTabs {
        bot_id: ws_bot,
        path: ws_path,
        tabs: ws_tabs,
    } = ws_action
    else {
        panic!("expected ordinary workspace restore, got {ws_action:?}");
    };
    assert!(ws_bot.is_none());
    assert_eq!(ws_path, path);
    assert_eq!(ws_tabs.len(), 1);
    assert_eq!(ws_tabs[0].session_id, "ordinary");
}

#[test]
fn bound_bot_and_workspace_scopes_do_not_cross_activate_or_drop_tabs() {
    let mut shell = sync_test_shell();
    let repo = PathBuf::from("/shared-repo");
    shell.bot_records.push(BotRecord {
        id: "bot-repo".into(),
        name: "RepoBot".into(),
        avatar: None,
        color: None,
        backend: Backend::Codex,
        workspace_dir: Some(repo.clone()),
        system_prompt: "repo persona".into(),
        memory_enabled: false,
        sessions: Vec::new(),
        created_at: 1,
    });
    shell.bots = shell.bot_records.iter().map(bot_entry_from_record).collect();

    // Seed a saved Bot tab (not yet seen live) alongside a live ordinary session.
    shell.saved_agent_tabs.push(SavedAgentTab {
        bot_id: Some("bot-repo".into()),
        worktree: repo.clone(),
        backend: Backend::Codex,
        session_id: "bot-1".into(),
        title: "bot-1".into(),
        active: true,
        order: 1,
    });
    let bot_tab = sample_session(&repo, Some("bot-repo"), "bot-1", true, true, 1);

    // Switching to the ordinary workspace at the same path must NOT restore the Bot tab.
    let action = shell_action_with_sessions(&mut shell, &[], |shell, ctx| {
        shell.handle_hit(HitTarget::SelectWorktree(repo.clone(), repo.clone()), ctx);
    });
    assert!(
        matches!(action, Some(ShellAgentAction::OpenWorktree { path, .. }) if path == repo)
    );
    assert!(shell.active_bot_id.is_none());

    // Switching from a live Bot session to a live ordinary session clears active_bot_id.
    shell.follow_bot_session(&[bot_tab]);
    assert_eq!(shell.active_bot_id.as_deref(), Some("bot-repo"));
    let plain_tab = sample_session(&repo, None, "plain-1", true, true, 2);
    shell.follow_bot_session(std::slice::from_ref(&plain_tab));
    assert!(shell.active_bot_id.is_none());

    // Persisting the ordinary scope keeps the unseen Bot's saved tab intact.
    shell.sync_agent_tabs(&[plain_tab]);
    assert_eq!(shell.saved_agent_tabs.len(), 2);
    assert!(
        shell
            .saved_agent_tabs
            .iter()
            .any(|t| t.session_id == "bot-1" && t.bot_id.as_deref() == Some("bot-repo"))
    );
    assert!(
        shell
            .saved_agent_tabs
            .iter()
            .any(|t| t.session_id == "plain-1" && t.bot_id.is_none())
    );

    // `+` inside the Bot panel preserves bot_id, honors the requested backend, and injects context.
    let new_action = shell_action(&mut shell, |shell, ctx| {
        shell.on_new_bot_session(ctx, "bot-repo".into(), "claude".into());
    });
    assert!(matches!(
        new_action,
        Some(ShellAgentAction::NewSession {
            bot_id: Some(id),
            path,
            backend_key,
            system_prompt: Some(prompt),
            ..
        }) if id == "bot-repo" && path == repo && backend_key == "claude" && prompt.contains("repo persona")
    ));
}

#[test]
fn sync_agent_tabs_persists_selected_in_worktree_when_parked() {
    let wt_active = PathBuf::from("/wt-active");
    let wt_parked = PathBuf::from("/wt-parked");
    let live = vec![
        sample_session(&wt_active, None, "a-1", true, true, 1),
        sample_session(&wt_active, None, "a-2", false, false, 2),
        sample_session(&wt_parked, None, "p-1", false, true, 10),
        sample_session(&wt_parked, None, "p-2", false, false, 20),
    ];
    let mut seen = BTreeSet::new();
    let mut restored = BTreeSet::new();

    let next = compute_next_saved_tabs(&live, &[], &mut seen, &mut restored);

    let saved = |id: &str| next.iter().find(|t| t.session_id == id).unwrap();
    assert!(saved("a-1").active);
    assert!(!saved("a-2").active);
    assert!(saved("p-1").active);
    assert!(!saved("p-2").active);
}

#[test]
fn build_display_sessions_preserves_saved_active_as_selected_in_worktree() {
    let wt_saved = PathBuf::from("/wt-saved");
    let saved_agent_tabs = vec![
        SavedAgentTab {
            bot_id: Some("bot-1".into()),
            worktree: wt_saved.clone(),
            backend: Backend::Codex,
            session_id: "s-1".into(),
            title: "s-1".into(),
            active: true,
            order: 10,
        },
        SavedAgentTab {
            bot_id: Some("bot-1".into()),
            worktree: wt_saved.clone(),
            backend: Backend::Codex,
            session_id: "s-2".into(),
            title: "s-2".into(),
            active: false,
            order: 20,
        },
    ];

    let display = merge_display_sessions(&[], &saved_agent_tabs, &BTreeSet::new());
    let find = |id: &str| display.iter().find(|s| s.id == id).unwrap();
    assert!(!find("s-1").active);
    assert!(find("s-1").selected_in_worktree);
    assert!(!find("s-2").active);
    assert!(!find("s-2").selected_in_worktree);
}

#[test]
fn pick_preferred_session_prefers_selected_in_worktree_over_order() {
    let bot_wt = PathBuf::from("/bot-wt");
    let repo_wt = PathBuf::from("/repo-wt");
    let live = [
        // Older tab is selected_in_worktree; newer tab is not. Neither is foreground active.
        sample_session(&bot_wt, Some("bot-1"), "bot-old-selected", false, true, 10),
        sample_session(&bot_wt, Some("bot-1"), "bot-new", false, false, 20),
        // Mixed worktree with a bot session.
        sample_session(&repo_wt, Some("bot-x"), "wt-bot", false, false, 30),
        sample_session(&repo_wt, None, "wt-old-selected", false, true, 15),
        sample_session(&repo_wt, None, "wt-new", false, false, 25),
    ];

    let bot_target =
        pick_preferred_session(live.iter().filter(|s| s.bot_id.as_deref() == Some("bot-1")))
            .unwrap();
    assert_eq!(bot_target.id, "bot-old-selected");

    let wt_target = pick_preferred_session(
        live.iter()
            .filter(|s| s.worktree == repo_wt && s.bot_id.is_none()),
    )
    .unwrap();
    assert_eq!(wt_target.id, "wt-old-selected");

    // Foreground active still wins over parked selected_in_worktree.
    let with_fg = [
        sample_session(&bot_wt, Some("bot-1"), "parked-sel", false, true, 100),
        sample_session(&bot_wt, Some("bot-1"), "fg-active", true, true, 1),
    ];
    assert_eq!(
        pick_preferred_session(with_fg.iter()).unwrap().id,
        "fg-active"
    );
}

#[test]
fn refreshed_worktrees_show_newly_added_and_persist() {
    let repo = PathBuf::from("/repo");
    let hidden_old = PathBuf::from("/repo-old-hidden");
    let new_wt = PathBuf::from("/repo-new");
    let mut visible = BTreeMap::from([(repo.clone(), vec![repo.clone()])]);
    let prev = vec![test_wt("/repo", "main"), test_wt("/repo-old-hidden", "old")];
    let curr = vec![
        test_wt("/repo", "main"),
        test_wt("/repo-old-hidden", "old"),
        test_wt("/repo-new", "feat/new"),
    ];

    let (changed, removed, added) =
        reconcile_refreshed_worktrees(&mut visible, &repo, Some(&prev), &curr, &[]);
    assert!(changed);
    assert!(removed.is_empty());
    assert_eq!(added, BTreeSet::from([new_wt.clone()]));
    assert_eq!(visible[&repo], vec![repo.clone(), new_wt]);
    assert!(!visible[&repo].contains(&hidden_old));
}

#[test]
fn first_worktree_load_preserves_hidden_worktrees() {
    let repo = PathBuf::from("/repo");
    let mut visible = BTreeMap::from([(repo.clone(), vec![repo.clone()])]);
    let curr = vec![test_wt("/repo", "main"), test_wt("/repo-old-hidden", "old")];

    let (changed, removed, added) =
        reconcile_refreshed_worktrees(&mut visible, &repo, None, &curr, &[]);
    assert!(!changed);
    assert!(removed.is_empty());
    assert!(added.is_empty());
    assert_eq!(visible[&repo], vec![repo]);
}

#[test]
fn refreshed_worktrees_remove_deleted_entries() {
    let repo = PathBuf::from("/repo");
    let gone = PathBuf::from("/repo-gone");
    let keep = PathBuf::from("/repo-keep");
    let mut visible =
        BTreeMap::from([(repo.clone(), vec![repo.clone(), keep.clone(), gone.clone()])]);
    let prev = vec![
        test_wt("/repo", "main"),
        test_wt("/repo-keep", "keep"),
        test_wt("/repo-gone", "gone"),
    ];
    let curr = vec![test_wt("/repo", "main"), test_wt("/repo-keep", "keep")];

    let (changed, removed, added) =
        reconcile_refreshed_worktrees(&mut visible, &repo, Some(&prev), &curr, &[]);
    assert!(changed);
    assert_eq!(removed, BTreeSet::from([gone]));
    assert!(added.is_empty());
    assert_eq!(visible[&repo], vec![repo, keep]);
}

#[test]
fn refreshed_worktrees_treat_equivalent_windows_paths_as_same() {
    let repo = PathBuf::from(r"C:\work\repo");
    let wt_old = PathBuf::from(r"C:\work\repo-wt");
    let wt_rewritten = PathBuf::from("c:/Work/REPO-WT/");
    let wt_new = PathBuf::from(r"C:\work\repo-new");
    let mut visible = BTreeMap::from([(repo.clone(), vec![repo.clone(), wt_old.clone()])]);
    let mut expanded = BTreeSet::from([wt_old.clone()]);
    let mut auto_expanded = BTreeSet::from([wt_old.clone()]);
    let mut prefs = nav_tree_prefs::NavTreePrefs::default();
    prefs.set_worktree_expanded(&wt_old, true);
    prefs.set_worktree_expanded(&wt_new, true);

    let prev = vec![
        test_wt(r"C:\work\repo", "main"),
        test_wt(r"C:\work\repo-wt", "feat/case"),
    ];
    // 仅等价路径换写（大小写、斜杠、尾部斜杠）时不得视为移除或新增，也不得丢展开态。
    let curr_only_rewrite = vec![
        test_wt("c:/WORK/repo/", "main"),
        test_wt("c:/Work/REPO-WT/", "feat/case"),
    ];
    let (changed, removed, added) = reconcile_refreshed_worktrees(
        &mut visible,
        &repo,
        Some(&prev),
        &curr_only_rewrite,
        &[],
    );
    assert!(!changed);
    assert!(removed.is_empty());
    assert!(added.is_empty());
    assert_eq!(visible[&repo], vec![repo.clone(), wt_old.clone()]);
    apply_refreshed_worktree_expansion(
        &mut expanded,
        &mut auto_expanded,
        &prefs,
        &removed,
        &added,
    );
    assert!(expanded.iter().any(|p| draw::same_path(p, &wt_rewritten)));
    assert!(
        auto_expanded
            .iter()
            .any(|p| draw::same_path(p, &wt_rewritten))
    );

    // 同一轮刷新中既有等价路径换写，又有真正新增工作树：不重复追加旧项，正常恢复新项偏好。
    let curr_with_new = vec![
        test_wt("c:/WORK/repo/", "main"),
        test_wt("c:/Work/REPO-WT/", "feat/case"),
        test_wt(r"C:\work\repo-new", "feat/new"),
    ];
    let (changed, removed, added) =
        reconcile_refreshed_worktrees(&mut visible, &repo, Some(&prev), &curr_with_new, &[]);
    assert!(changed);
    assert!(removed.is_empty());
    assert_eq!(added, BTreeSet::from([wt_new.clone()]));
    assert_eq!(
        visible[&repo],
        vec![repo, wt_old.clone(), wt_new.clone()]
    );
    apply_refreshed_worktree_expansion(
        &mut expanded,
        &mut auto_expanded,
        &prefs,
        &removed,
        &added,
    );
    assert!(expanded.iter().any(|p| draw::same_path(p, &wt_rewritten)));
    assert!(expanded.iter().any(|p| draw::same_path(p, &wt_new)));
    assert!(
        auto_expanded
            .iter()
            .any(|p| draw::same_path(p, &wt_rewritten))
    );
}

#[test]
fn refreshed_worktrees_handle_empty_main_only_list_on_remove_and_reappear() {
    let repo = PathBuf::from("/repo");
    let wt_saved = PathBuf::from("/repo-wt-saved");
    let mut visible = BTreeMap::from([(repo.clone(), vec![repo.clone(), wt_saved.clone()])]);
    let mut expanded = BTreeSet::from([repo.clone(), wt_saved.clone()]);
    let mut auto_expanded = BTreeSet::from([wt_saved.clone()]);
    let mut prefs = nav_tree_prefs::NavTreePrefs::default();
    prefs.set_worktree_expanded(&wt_saved, true);

    let full = vec![test_wt("/repo", "main"), test_wt("/repo-wt-saved", "feat")];
    // 移除最后一个附属工作树后，git.worktrees() 在主树单独时返回空列表 []。
    let (changed, removed, added) =
        reconcile_refreshed_worktrees(&mut visible, &repo, Some(&full), &[], &[]);
    assert!(changed);
    assert_eq!(removed, BTreeSet::from([wt_saved.clone()]));
    assert!(added.is_empty());
    assert_eq!(visible[&repo], vec![repo.clone()]);
    apply_refreshed_worktree_expansion(
        &mut expanded,
        &mut auto_expanded,
        &prefs,
        &removed,
        &added,
    );
    assert!(expanded.iter().any(|p| draw::same_path(p, &repo)));
    assert!(!expanded.iter().any(|p| draw::same_path(p, &wt_saved)));
    assert!(auto_expanded.is_empty());

    // 若用户隐藏了主树，随后从空列表 [] 再次发现附属工作树时，不应将主树误判为新增或强制回显。
    visible.insert(repo.clone(), Vec::new());
    let (changed, removed, added) =
        reconcile_refreshed_worktrees(&mut visible, &repo, Some(&[]), &full, &[]);
    assert!(changed);
    assert!(removed.is_empty());
    assert_eq!(added, BTreeSet::from([wt_saved.clone()]));
    assert_eq!(visible[&repo], vec![wt_saved.clone()]);
    apply_refreshed_worktree_expansion(
        &mut expanded,
        &mut auto_expanded,
        &prefs,
        &removed,
        &added,
    );
    assert!(expanded.iter().any(|p| draw::same_path(p, &wt_saved)));
}

#[test]
fn apply_refreshed_worktree_expansion_cleans_removed_before_restoring_added() {
    let wt_saved_open = PathBuf::from(r"C:\work\wt-open");
    let wt_saved_open_alt = PathBuf::from("c:/Work/WT-OPEN/");
    let wt_saved_closed = PathBuf::from(r"C:\work\wt-closed");
    let wt_saved_closed_alt = PathBuf::from("c:/Work/WT-CLOSED/");

    let mut prefs = nav_tree_prefs::NavTreePrefs::default();
    prefs.set_worktree_expanded(&wt_saved_open, true);
    prefs.set_worktree_expanded(&wt_saved_closed, false);

    let mut expanded = BTreeSet::from([wt_saved_open.clone(), wt_saved_closed.clone()]);
    let mut auto_expanded = BTreeSet::from([wt_saved_open.clone()]);
    let removed = BTreeSet::from([wt_saved_open.clone(), wt_saved_closed]);
    let added = BTreeSet::from([wt_saved_open_alt.clone(), wt_saved_closed_alt.clone()]);

    apply_refreshed_worktree_expansion(
        &mut expanded,
        &mut auto_expanded,
        &prefs,
        &removed,
        &added,
    );
    assert!(
        expanded
            .iter()
            .any(|p| draw::same_path(p, &wt_saved_open_alt))
    );
    assert!(
        !expanded
            .iter()
            .any(|p| draw::same_path(p, &wt_saved_closed_alt))
    );
    assert!(
        !auto_expanded
            .iter()
            .any(|p| draw::same_path(p, &wt_saved_open))
    );
}

#[test]
fn snapshot_sync_appends_runtime_added_worktrees_without_unhiding_old() {
    let repo = PathBuf::from("/repo");
    let hidden_locally = PathBuf::from("/repo-hidden");
    let dispatched = PathBuf::from("/repo-dispatched");
    let other_repo = PathBuf::from("/other");
    let mut local = BTreeMap::from([(repo.clone(), vec![repo.clone()])]);
    let previous = BTreeMap::from([(repo.clone(), vec![repo.clone(), hidden_locally.clone()])]);
    let current = BTreeMap::from([
        (
            repo.clone(),
            vec![repo.clone(), hidden_locally.clone(), dispatched.clone()],
        ),
        (other_repo.clone(), vec![other_repo.clone()]),
    ]);

    sync_visible_worktrees_from_snapshot(&mut local, &previous, &current);
    assert_eq!(local[&repo], vec![repo, dispatched]);
    assert!(!local[&PathBuf::from("/repo")].contains(&hidden_locally));
    assert_eq!(local[&other_repo], vec![other_repo]);
}

#[test]
fn poll_host_dispatches_reports_error_code_without_fallback() {
    let dir = std::env::temp_dir().join(format!(
        "winc-ade-poll-no-fb-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let wt = dir.join("wt");
    std::fs::create_dir_all(&wt).unwrap();

    let mut runtime = RuntimeClient::start_in_process(
        RuntimeConfig {
            state_path: None,
            host_managed_dispatch: true,
        },
        || {},
    );
    // quota_exceeded must report error_code/retry_at and must NOT auto-dispatch a fallback backend.
    runtime
        .send(RuntimeCommand::DispatchTask(
            winc_ade_runtime::DispatchRequest {
                repo: dir.clone(),
                branch: "feat/no-fb".to_owned(),
                base_ref: None,
                backend: None,
                brief: "fix bug".to_owned(),
                from_bot: Some("bot-2".to_owned()),
                worktree_path: Some(wt.clone()),
                model: None,
                effort: None,
                permissions: None,
                fallback_backends: Vec::new(),
            },
        ))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && runtime.snapshot().dispatches.is_empty() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let d1 = runtime.snapshot().dispatches[0].clone();

    let mut active_host_dispatches = BTreeMap::new();
    active_host_dispatches.insert(
        d1.id.clone(),
        DispatchTrack {
            last_running: true,
            last_failed: false,
            reported_terminal: false,
            branch: d1.branch.clone(),
            from_bot: d1.from_bot.clone(),
        },
    );
    let failed_quota_session = ShellAgentSession {
        bot_id: None,
        dispatch_id: Some(d1.id.clone()),
        worktree: wt.clone(),
        backend_key: "codex",
        id: "thread-1".to_owned(),
        title: "d1".to_owned(),
        active: false,
        selected_in_worktree: false,
        running: false,
        waiting: false,
        failed: true,
        error_code: Some("quota_exceeded".to_owned()),
        retry_at: Some("4:09 AM".to_owned()),
        completed_at: None,
        order: 1,
    };
    poll_host_dispatches_on(
        &mut runtime,
        &mut active_host_dispatches,
        &[failed_quota_session],
    );

    runtime.send(RuntimeCommand::Ping).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if runtime.drain_events().contains(&RuntimeEvent::Pong) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let snap = runtime.snapshot();
    assert_eq!(snap.dispatches.len(), 1, "must not auto-dispatch fallback");
    let updated_d1 = snap.dispatches.iter().find(|d| d.id == d1.id).unwrap();
    assert_eq!(updated_d1.error_code.as_deref(), Some("quota_exceeded"));
    assert_eq!(updated_d1.retry_at.as_deref(), Some("4:09 AM"));
    let sum = updated_d1.summary.as_deref().unwrap_or("");
    assert!(sum.contains("quota_exceeded"), "summary: {sum}");
    assert!(sum.contains("4:09 AM"), "summary: {sum}");
    assert!(!sum.contains("切换至"), "summary must not switch: {sum}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn auto_expand_running_worktree_once_and_respects_manual_collapse() {
    let mut expanded = BTreeSet::new();
    let mut auto_expanded = BTreeSet::new();
    let wt = PathBuf::from("G:/code/Winc.worktrees/ade-task");
    let running_session = ShellAgentSession {
        bot_id: None,
        dispatch_id: Some("d-1".to_owned()),
        worktree: wt.clone(),
        backend_key: "codex",
        id: "t-1".to_owned(),
        title: "task".to_owned(),
        active: false,
        selected_in_worktree: false,
        running: true,
        waiting: false,
        failed: false,
        error_code: None,
        retry_at: None,
        completed_at: None,
        order: 1,
    };

    // 首次出现 running 会话时自动展开。
    sync_auto_expanded_worktrees(
        &mut expanded,
        &mut auto_expanded,
        std::slice::from_ref(&running_session),
    );
    assert!(expanded.contains(&wt));
    assert!(auto_expanded.contains(&wt));

    // 用户手动收起后，只要该轮任务仍在运行，就不会被强行弹回。
    expanded.remove(&wt);
    sync_auto_expanded_worktrees(
        &mut expanded,
        &mut auto_expanded,
        std::slice::from_ref(&running_session),
    );
    assert!(!expanded.contains(&wt));
    assert!(auto_expanded.contains(&wt));

    // 任务全部完成后清理 auto_expanded 记录，下一轮新任务可再次自动展开。
    let mut idle_session = running_session.clone();
    idle_session.running = false;
    sync_auto_expanded_worktrees(&mut expanded, &mut auto_expanded, &[idle_session]);
    assert!(!auto_expanded.contains(&wt));
    assert!(!expanded.contains(&wt));

    sync_auto_expanded_worktrees(&mut expanded, &mut auto_expanded, &[running_session]);
    assert!(expanded.contains(&wt));
}

