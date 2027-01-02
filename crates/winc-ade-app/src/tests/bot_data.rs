//! 任务单/派工分组、Home 文件预览、临时工作树与额度探测测试。

use super::*;

#[test]
fn partition_bot_items_groups_by_active_bot() {
    let items = vec![
        make_test_item("1", "bot-a", "bot-b", BotItemStatus::Open),
        make_test_item("2", "bot-b", "bot-a", BotItemStatus::Open),
        make_test_item("3", "bot-c", "bot-d", BotItemStatus::Open),
        make_test_item("4", "bot-a", "bot-b", BotItemStatus::Done),
        make_test_item("5", "bot-b", "bot-a", BotItemStatus::Cancelled),
        make_test_item("6", "bot-c", "bot-d", BotItemStatus::Done),
    ];

    let g = partition_bot_items(&items, Some("bot-b"));
    fn ids<'a>(v: &[&'a BotItemRecord]) -> Vec<&'a str> {
        v.iter().map(|i| i.id.as_str()).collect()
    }
    assert_eq!(ids(&g.received), vec!["1"]);
    assert_eq!(ids(&g.outgoing), vec!["2"]);
    assert_eq!(ids(&g.done), vec!["4", "5"]);

    let all = partition_bot_items(&items, None);
    assert_eq!(ids(&all.received), vec!["1", "2", "3"]);
    assert!(all.outgoing.is_empty());
    assert_eq!(ids(&all.done), vec!["4", "5", "6"]);
}

#[test]
fn count_open_items_by_bot_counts_only_open_by_to_bot() {
    let items = vec![
        make_test_item("1", "bot-a", "bot-b", BotItemStatus::Open),
        make_test_item("2", "bot-c", "bot-b", BotItemStatus::Open),
        make_test_item("3", "bot-b", "bot-a", BotItemStatus::Open),
        make_test_item("4", "bot-a", "bot-b", BotItemStatus::Done),
        make_test_item("5", "bot-a", "bot-c", BotItemStatus::Cancelled),
    ];

    let counts = count_open_items_by_bot(&items);
    assert_eq!(counts.get("bot-b"), Some(&2));
    assert_eq!(counts.get("bot-a"), Some(&1));
    assert_eq!(counts.get("bot-c"), None);
}

#[test]
fn partition_bot_dispatches_filters_and_sorts_desc() {
    fn make_dispatch(id: &str, from_bot: Option<&str>, updated_at: u64) -> DispatchRecord {
        DispatchRecord {
            id: id.to_owned(),
            repo: PathBuf::from("/repo"),
            branch: format!("branch-{id}"),
            base_ref: None,
            worktree: PathBuf::from(format!("/repo.worktrees/{id}")),
            backend: Backend::Codex,
            brief: "brief".to_owned(),
            from_bot: from_bot.map(str::to_owned),
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: Vec::new(),
            session_id: format!("s-{id}"),
            status: DispatchStatus::Running,
            summary: None,
            error_code: None,
            retry_at: None,
            requested_backend: None,
            fallback_reason: None,
            created_at: updated_at,
            updated_at,
        }
    }

    let dispatches = vec![
        make_dispatch("d-1", Some("bot-a"), 100),
        make_dispatch("d-2", Some("bot-b"), 300),
        make_dispatch("d-3", Some("bot-a"), 200),
        make_dispatch("d-4", Some("bot-a"), 200),
        make_dispatch("d-5", None, 250),
    ];

    let a_ids: Vec<&str> = partition_bot_dispatches(&dispatches, Some("bot-a"))
        .into_iter()
        .map(|d| d.id.as_str())
        .collect();
    assert_eq!(a_ids, vec!["d-4", "d-3", "d-1"]);

    let all_ids: Vec<&str> = partition_bot_dispatches(&dispatches, None)
        .into_iter()
        .map(|d| d.id.as_str())
        .collect();
    assert_eq!(all_ids, vec!["d-2", "d-5", "d-4", "d-3", "d-1"]);
}

#[test]
fn scope_bot_panel_data_returns_empty_when_no_active_bot() {
    fn make_dispatch(id: &str, from_bot: Option<&str>, updated_at: u64) -> DispatchRecord {
        DispatchRecord {
            id: id.to_owned(),
            repo: PathBuf::from("/repo"),
            branch: format!("branch-{id}"),
            base_ref: None,
            worktree: PathBuf::from(format!("/repo.worktrees/{id}")),
            backend: Backend::Codex,
            brief: "brief".to_owned(),
            from_bot: from_bot.map(str::to_owned),
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: Vec::new(),
            session_id: format!("s-{id}"),
            status: DispatchStatus::Running,
            summary: None,
            error_code: None,
            retry_at: None,
            requested_backend: None,
            fallback_reason: None,
            created_at: updated_at,
            updated_at,
        }
    }

    let items = vec![
        make_test_item("1", "bot-a", "bot-b", BotItemStatus::Open),
        make_test_item("2", "bot-b", "bot-a", BotItemStatus::Open),
    ];
    let dispatches = vec![
        make_dispatch("d-1", Some("bot-a"), 100),
        make_dispatch("d-2", Some("bot-b"), 200),
    ];
    let mut sessions = vec![
        ShellAgentSession {
            worktree: PathBuf::from("/wt-a"),
            bot_id: Some("bot-a".to_owned()),
            dispatch_id: None,
            backend_key: "codex",
            id: "s-a".to_owned(),
            title: "A".to_owned(),
            active: false,
            selected_in_worktree: false,
            running: false,
            waiting: false,
            failed: false,
            error_code: None,
            retry_at: None,
            order: 1,
            completed_at: None,
        },
        ShellAgentSession {
            worktree: PathBuf::from("/wt-b"),
            bot_id: Some("bot-b".to_owned()),
            dispatch_id: None,
            backend_key: "codex",
            id: "s-b".to_owned(),
            title: "B".to_owned(),
            active: false,
            selected_in_worktree: false,
            running: false,
            waiting: false,
            failed: false,
            error_code: None,
            retry_at: None,
            order: 2,
            completed_at: None,
        },
    ];

    let (empty_items, empty_dispatches, empty_sessions) =
        scope_bot_panel_data(&items, &dispatches, &sessions, None);
    assert!(empty_items.received.is_empty());
    assert!(empty_items.outgoing.is_empty());
    assert!(empty_items.done.is_empty());
    assert!(empty_dispatches.is_empty());
    assert!(empty_sessions.is_empty());

    let (a_items, a_dispatches, a_sessions) =
        scope_bot_panel_data(&items, &dispatches, &sessions, Some("bot-a"));
    assert_eq!(a_items.received.len(), 1);
    assert_eq!(a_items.received[0].id, "2");
    assert_eq!(a_items.outgoing.len(), 1);
    assert_eq!(a_items.outgoing[0].id, "1");
    assert_eq!(a_dispatches.len(), 1);
    assert_eq!(a_dispatches[0].id, "d-1");
    assert_eq!(a_sessions.len(), 1);
    assert_eq!(a_sessions[0].id, "s-a");
    let mut worker = sample_session(
        Path::new("/repo.worktrees/d-1"),
        None,
        "worker-a",
        false,
        true,
        3,
    );
    worker.dispatch_id = Some("d-1".into());
    worker.waiting = true;
    let mut other_worker = worker.clone();
    other_worker.id = "worker-b".into();
    other_worker.dispatch_id = Some("d-2".into());
    sessions.extend([worker, other_worker]);
    let (_, _, a_sessions) =
        scope_bot_panel_data(&items, &dispatches, &sessions, Some("bot-a"));
    assert_eq!(
        a_sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        vec!["s-a", "worker-a"]
    );
    assert_eq!(a_sessions.iter().filter(|s| s.waiting).count(), 1);
}

#[test]
fn validate_active_bot_id_clears_deleted_bot() {
    let bots = vec![BotRecord {
        id: "bot-a".to_owned(),
        name: "Bot A".to_owned(),
        backend: Backend::Codex,
        avatar: None,
        color: None,
        workspace_dir: None,
        system_prompt: String::new(),
        memory_enabled: false,
        sessions: Vec::new(),
        created_at: 0,
    }];
    assert_eq!(validate_active_bot_id(Some("bot-a"), &bots), Some("bot-a"));
    assert_eq!(validate_active_bot_id(Some("bot-deleted"), &bots), None);
    assert_eq!(validate_active_bot_id(None, &bots), None);
}

#[test]
fn home_click_preview_and_editor_respect_managed_files() {
    let mut shell = sync_test_shell();
    let root = shell.active_bots_root();
    std::fs::create_dir_all(&root).unwrap();
    let soul = root.join("SOUL.md");
    let managed = root.join("bot.json");
    std::fs::write(&soul, "role").unwrap();
    std::fs::write(&managed, "{}").unwrap();
    shell.bot_panel_tab = BotPanelTab::Files;
    shell.bot_home_files_cache = shell.home_tree.list(&root);
    with_test_context(|ctx| {
        shell.handle_hit(HitTarget::OpenBotFile(soul.clone()), ctx);
        assert!(ctx.actions.open_file.is_none());
        shell.home_tree.pending.as_mut().unwrap().1 -= Duration::from_secs(1);
        shell.on_wake(ctx);
        assert_eq!(shell.bot_file_preview.take().unwrap().content, "role");
        shell.handle_hit(HitTarget::HomeEditor(managed), ctx);
        assert!(ctx.actions.open_file.is_none());
        for _ in 0..2 {
            shell.handle_hit(HitTarget::OpenBotFile(soul.clone()), ctx);
        }
        assert_eq!(ctx.actions.open_file.as_ref().unwrap().0, soul);
    });
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn collect_bot_home_files_orders_and_skips_missing() {
    let base = std::env::temp_dir().join(format!(
        "winc-ade-bot-home-files-{}-{}",
        std::process::id(),
        now_secs()
    ));
    let _ = std::fs::remove_dir_all(&base);
    let rec = BotRecord {
        id: "bot-test".to_owned(),
        name: "测试 Bot".to_owned(),
        avatar: None,
        color: None,
        backend: Backend::Codex,
        system_prompt: String::new(),
        workspace_dir: None,
        memory_enabled: true,
        sessions: Vec::new(),
        created_at: 0,
    };
    let paths = BotHomePaths::from_record(&base, &rec);
    std::fs::create_dir_all(&paths.memory_dir).expect("create memory dir");
    std::fs::create_dir_all(paths.skills_dir.join("zeta")).expect("create skill zeta");
    std::fs::create_dir_all(paths.skills_dir.join("alpha")).expect("create skill alpha");
    std::fs::create_dir_all(paths.skills_dir.join("empty")).expect("create empty skill");

    // Only create SOUL.md (leave MEMORY.md missing to ensure missing items are skipped).
    std::fs::write(&paths.soul_md, "# Soul").expect("write SOUL.md");
    std::fs::write(paths.memory_dir.join("b.md"), "b").expect("write b.md");
    std::fs::write(paths.memory_dir.join("a.md"), "a").expect("write a.md");
    std::fs::write(paths.memory_dir.join("ignore.txt"), "txt").expect("write ignore.txt");
    std::fs::write(paths.skills_dir.join("zeta").join("SKILL.md"), "z").expect("write z");
    std::fs::write(paths.skills_dir.join("alpha").join("SKILL.md"), "a").expect("write a");

    let files = collect_bot_home_files(&paths);
    assert_eq!(files.len(), 3);
    let mut tree = home_tree::HomeTree::default();
    tree.list(&paths.home_dir);
    for path in [
        &paths.memory_dir,
        &paths.skills_dir,
        &paths.skills_dir.join("alpha"),
    ] {
        tree.toggle(path.clone());
    }
    let expanded = tree.list(&paths.home_dir);
    assert!(
        expanded
            .iter()
            .any(|e| e.title == "ignore.txt" && e.group == BotHomeFileGroup::Memory)
    );
    assert_eq!(expanded.iter().filter(|e| e.title == "SKILL.md").count(), 1);
    assert!(expanded.iter().any(|e| e.title == "empty" && e.directory));
    let mut field = TextField::default();
    field.set_text("../escape");
    tree.edit = Some((HomeAction::File, paths.home_dir.clone(), field));
    assert!(tree.apply().is_err());
    tree.edit = Some((
        HomeAction::Delete,
        paths.memory_dir.clone(),
        TextField::default(),
    ));
    assert!(tree.apply().is_err());
    std::fs::write(&paths.agents_md, "managed").unwrap();
    tree.edit = Some((
        HomeAction::Delete,
        paths.agents_md.clone(),
        TextField::default(),
    ));
    assert!(tree.apply().is_err());
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn read_bot_file_preview_truncates_utf8_safely_and_handles_missing() {
    let base = std::env::temp_dir().join(format!(
        "winc-ade-bot-preview-{}-{}",
        std::process::id(),
        now_secs()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("create temp dir");

    let file = base.join("MEMORY.md");
    let text = "你好世界".repeat(10); // 120 bytes (3 bytes per char)
    std::fs::write(&file, &text).expect("write MEMORY.md");

    // 10 bytes cuts right inside the 4th CJK character (bytes 9..12).
    let preview = read_bot_file_preview(&file, 10);
    assert!(preview.truncated);
    assert_eq!(preview.title, "MEMORY.md");
    assert_eq!(preview.content, "你好世");

    let missing = read_bot_file_preview(&base.join("does-not-exist.md"), 64);
    assert!(!missing.truncated);
    assert!(missing.content.contains("无法读取文件"));

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn resolve_dispatch_source_tab_prefers_exact_source_or_falls_back() {
    let wt = PathBuf::from("/bot");
    let sessions = vec![
        sample_session(&wt, Some("bot-1"), "source", false, false, 1),
        sample_session(&wt, Some("bot-1"), "preferred", true, true, 2),
    ];
    let target = DispatchSourceTab {
        bot_id: "bot-1".into(),
        worktree: wt,
        backend_key: sessions[0].backend_key.to_owned(),
        session_id: "source".into(),
    };
    assert_eq!(
        resolve_dispatch_source_tab(Some(&target), "bot-1", &sessions)
            .unwrap()
            .id,
        "source"
    );
    assert!(resolve_dispatch_source_tab(None, "bot-1", &sessions).is_none());
    assert!(resolve_dispatch_source_tab(Some(&target), "bot-2", &sessions).is_none());
    assert!(resolve_dispatch_source_tab(Some(&target), "bot-1", &sessions[1..]).is_none());
    let other_bot = vec![sample_session(
        &target.worktree,
        Some("bot-2"),
        "source",
        true,
        true,
        1,
    )];
    assert!(resolve_dispatch_source_tab(Some(&target), "bot-1", &other_bot).is_none());
}

#[test]
fn compute_temp_worktrees_marks_linked_dispatch_and_skips_main_repo() {
    let repo = PathBuf::from("/repo");
    let wt = PathBuf::from("/repo.worktrees/task-1");
    let dispatches = vec![
        winc_ade_runtime::DispatchRecord {
            id: "d-main".into(),
            repo: repo.clone(),
            branch: "main".into(),
            base_ref: None,
            worktree: repo.clone(),
            backend: Backend::Codex,
            brief: "main".into(),
            from_bot: None,
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: Vec::new(),
            session_id: "s-1".into(),
            status: winc_ade_runtime::DispatchStatus::Completed,
            summary: None,
            error_code: None,
            retry_at: None,
            requested_backend: None,
            fallback_reason: None,
            created_at: 100,
            updated_at: 200,
        },
        winc_ade_runtime::DispatchRecord {
            id: "d-wt".into(),
            repo: repo.clone(),
            branch: "task-1".into(),
            base_ref: None,
            worktree: wt.clone(),
            backend: Backend::Codex,
            brief: "wt".into(),
            from_bot: Some("bot-1".into()),
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: Vec::new(),
            session_id: "s-2".into(),
            status: winc_ade_runtime::DispatchStatus::Completed,
            summary: None,
            error_code: None,
            retry_at: None,
            requested_backend: None,
            fallback_reason: None,
            created_at: 100,
            updated_at: 200,
        },
    ];
    let map = compute_temp_worktrees(&dispatches);
    assert_eq!(map.len(), 1);
    assert_eq!(map[&wt].repo, repo);
    assert_eq!(map[&wt].from_bot.as_deref(), Some("bot-1"));
    let mut records = dispatches.clone();
    for (updated_at, from_bot) in [
        (500, Some("  ")),
        (400, None),
        (300, Some(" bot-new ")),
        (250, Some("bot-old")),
    ] {
        let mut record = dispatches[1].clone();
        record.updated_at = updated_at;
        record.from_bot = from_bot.map(str::to_owned);
        records.push(record);
    }
    assert_eq!(
        compute_temp_worktrees(&records)[&wt].from_bot.as_deref(),
        Some("bot-new")
    );
    records.reverse();
    assert_eq!(
        compute_temp_worktrees(&records)[&wt].from_bot.as_deref(),
        Some("bot-new")
    );
    records.iter_mut().for_each(|d| d.from_bot = None);
    assert_eq!(compute_temp_worktrees(&records)[&wt].from_bot, None);
    records
        .iter_mut()
        .for_each(|d| d.from_bot = Some(" ".into()));
    assert_eq!(compute_temp_worktrees(&records)[&wt].from_bot, None);
    records[0].worktree = PathBuf::new();
    assert!(!compute_temp_worktrees(&records).contains_key(&PathBuf::new()));
}

#[test]
fn evaluate_temp_worktree_actions_hides_at_5m_and_deletes_at_24h() {
    let repo = PathBuf::from("/repo");
    let wt = PathBuf::from("/repo.worktrees/temp-task");
    let mut dispatches = vec![winc_ade_runtime::DispatchRecord {
        id: "d-1".into(),
        repo: repo.clone(),
        branch: "temp-task".into(),
        base_ref: None,
        worktree: wt.clone(),
        backend: Backend::Codex,
        brief: "do task".into(),
        from_bot: Some("bot-1".into()),
        model: None,
        effort: None,
        permissions: None,
        fallback_backends: Vec::new(),
        session_id: "s-1".into(),
        status: winc_ade_runtime::DispatchStatus::Completed,
        summary: None,
        error_code: None,
        retry_at: None,
        requested_backend: None,
        fallback_reason: None,
        created_at: 1_000,
        updated_at: 1_000,
    }];
    let temp_map = compute_temp_worktrees(&dispatches);
    let visible = BTreeMap::from([(repo.clone(), vec![repo.clone(), wt.clone()])]);
    let empty_sessions = Vec::new();
    let empty_live = Vec::new();
    let empty_ts = BTreeMap::new();

    // Under 5 minutes -> no action.
    assert!(
        evaluate_temp_worktree_actions(
            &temp_map,
            &dispatches,
            &empty_sessions,
            &empty_live,
            &visible,
            &empty_ts,
            &empty_ts,
            None,
            1_000 + TEMP_WT_HIDE_SECS - 1,
        )
        .is_empty()
    );

    // At 5 minutes -> Hide.
    assert_eq!(
        evaluate_temp_worktree_actions(
            &temp_map,
            &dispatches,
            &empty_sessions,
            &empty_live,
            &visible,
            &empty_ts,
            &empty_ts,
            None,
            1_000 + TEMP_WT_HIDE_SECS,
        ),
        vec![TempWorktreeAction::Hide {
            repo: repo.clone(),
            worktree: wt.clone(),
        }]
    );

    // If user is currently viewing it -> no action.
    assert!(
        evaluate_temp_worktree_actions(
            &temp_map,
            &dispatches,
            &empty_sessions,
            &empty_live,
            &visible,
            &empty_ts,
            &empty_ts,
            Some(wt.as_path()),
            1_000 + TEMP_WT_DELETE_SECS,
        )
        .is_empty()
    );

    // User interacted recently -> resets the 5m timer.
    let recent_interaction = BTreeMap::from([(wt.clone(), 1_000 + TEMP_WT_HIDE_SECS)]);
    assert!(
        evaluate_temp_worktree_actions(
            &temp_map,
            &dispatches,
            &empty_sessions,
            &empty_live,
            &visible,
            &recent_interaction,
            &empty_ts,
            None,
            1_000 + TEMP_WT_HIDE_SECS + 60,
        )
        .is_empty()
    );

    // Already hidden at 5m -> no redundant Hide.
    let hidden_visible = BTreeMap::from([(repo.clone(), vec![repo.clone()])]);
    assert!(
        evaluate_temp_worktree_actions(
            &temp_map,
            &dispatches,
            &empty_sessions,
            &empty_live,
            &hidden_visible,
            &empty_ts,
            &empty_ts,
            None,
            1_000 + TEMP_WT_HIDE_SECS + 10,
        )
        .is_empty()
    );

    // At 24 hours -> Delete even when already hidden.
    assert_eq!(
        evaluate_temp_worktree_actions(
            &temp_map,
            &dispatches,
            &empty_sessions,
            &empty_live,
            &hidden_visible,
            &empty_ts,
            &empty_ts,
            None,
            1_000 + TEMP_WT_DELETE_SECS,
        ),
        vec![TempWorktreeAction::Delete {
            repo: repo.clone(),
            worktree: wt.clone(),
        }]
    );

    // Retry cooldown skips duplicate Delete.
    let attempted = BTreeMap::from([(wt.clone(), 1_000 + TEMP_WT_DELETE_SECS)]);
    assert!(
        evaluate_temp_worktree_actions(
            &temp_map,
            &dispatches,
            &empty_sessions,
            &empty_live,
            &hidden_visible,
            &empty_ts,
            &attempted,
            None,
            1_000 + TEMP_WT_DELETE_SECS + 60,
        )
        .is_empty()
    );

    // Active dispatch never hides or deletes.
    dispatches[0].status = winc_ade_runtime::DispatchStatus::Running;
    assert!(
        evaluate_temp_worktree_actions(
            &temp_map,
            &dispatches,
            &empty_sessions,
            &empty_live,
            &visible,
            &empty_ts,
            &empty_ts,
            None,
            1_000 + TEMP_WT_DELETE_SECS * 2,
        )
        .is_empty()
    );
}


#[test]
fn build_connected_quotas_preserves_codex_probe_error_when_host_windows_empty() {
    let mut shell = sync_test_shell();
    shell.codex_quota_cache = Some(AgentQuotaSnapshot {
        backend: Backend::Codex,
        tier: None,
        buckets: Vec::new(),
        updated_at: 100,
        error: Some("failed to fetch codex rate limits".to_owned()),
    });
    let sessions = [ShellAgentSession {
        bot_id: None,
        dispatch_id: None,
        worktree: PathBuf::from("/tmp/repo"),
        backend_key: "codex",
        id: "s1".to_owned(),
        title: "t".to_owned(),
        active: true,
        selected_in_worktree: true,
        running: false,
        waiting: false,
        failed: false,
        error_code: None,
        retry_at: None,
        completed_at: None,
        order: 1,
    }];
    let host_quotas = [winc_app::shell::ShellAgentQuota {
        backend_key: "codex",
        tier: None,
        windows: Vec::new(),
    }];
    let out = shell.build_connected_quotas(
        &sessions,
        &host_quotas,
        [
            Backend::Codex,
            Backend::Antigravity,
            Backend::Claude,
            Backend::OpenCode,
        ],
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].backend, Backend::Codex);
    assert_eq!(
        out[0].error.as_deref(),
        Some("failed to fetch codex rate limits")
    );
}
