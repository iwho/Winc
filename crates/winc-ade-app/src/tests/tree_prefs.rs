//! 左侧混合树折叠/展开偏好（U1/U2）与持久化失败提示测试。

use super::*;

#[test]
fn u1_mixed_tree_toggles_survive_refresh_and_restart() {
    let base = std::env::temp_dir().join(format!(
        "ade-u1-tree-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let bots_root = base.join("bots");
    let prefs_path = base.join("ade-nav-tree.json");
    std::fs::create_dir_all(&bots_root).unwrap();

    let repo_a = base.join("repo-a");
    let repo_b = base.join("repo-b");
    let wt_a1 = base.join("repo-a-wt-1");
    let wt_a2 = base.join("repo-a-wt-2");
    let wt_b1 = base.join("repo-b-wt-1");

    let make_snapshot = |bots: Vec<BotRecord>| {
        let mut snapshot = RuntimeSnapshot::default();
        snapshot.ui.bots_root = Some(bots_root.clone());
        snapshot.ui.bots_repo_url = Some("https://example.com/bots.git".into());
        snapshot.ui.bots_auto_sync = false;
        snapshot.projects = vec![
            make_test_project(&repo_a, "repo-a", 1),
            make_test_project(&repo_b, "repo-b", 2),
        ];
        snapshot.worktrees.insert(
            repo_a.clone(),
            vec![
                WorktreeRecord {
                    path: repo_a.clone(),
                    branch: Some("main".into()),
                    oid: None,
                    locked: false,
                    prunable: false,
                },
                WorktreeRecord {
                    path: wt_a1.clone(),
                    branch: Some("feat-a1".into()),
                    oid: None,
                    locked: false,
                    prunable: false,
                },
                WorktreeRecord {
                    path: wt_a2.clone(),
                    branch: Some("feat-a2".into()),
                    oid: None,
                    locked: false,
                    prunable: false,
                },
            ],
        );
        snapshot.worktrees.insert(
            repo_b.clone(),
            vec![
                WorktreeRecord {
                    path: repo_b.clone(),
                    branch: Some("main".into()),
                    oid: None,
                    locked: false,
                    prunable: false,
                },
                WorktreeRecord {
                    path: wt_b1.clone(),
                    branch: Some("feat-b1".into()),
                    oid: None,
                    locked: false,
                    prunable: false,
                },
            ],
        );
        snapshot.bots = bots;
        snapshot
    };

    let initial_bots = vec![
        make_test_bot("bot-1", "Bot 1"),
        make_test_bot("bot-2", "Bot 2"),
        make_test_bot("bot-3", "Bot 3"),
    ];
    let mut shell = WincAdeShell::with_runtime_snapshot_with_prefs(
        AppWake::Noop,
        RuntimeClient::new(),
        make_snapshot(initial_bots.clone()),
        Some(prefs_path.clone()),
    );

    // 混合切换项目总组/单项、Bot总组/单项、worktree。
    hit_action(&mut shell, HitTarget::ToggleProjectsSection);
    hit_action(&mut shell, HitTarget::ToggleProject(repo_a.clone()));
    hit_action(&mut shell, HitTarget::ToggleBotsSection);
    hit_action(&mut shell, HitTarget::ToggleBot("bot-1".into()));
    hit_action(&mut shell, HitTarget::ToggleBot("bot-2".into()));
    hit_action(&mut shell, HitTarget::ToggleBot("bot-2".into()));
    hit_action(&mut shell, HitTarget::ToggleBot("bot-3".into()));
    hit_action(&mut shell, HitTarget::ToggleWorktreeSessions(wt_a1.clone()));
    hit_action(&mut shell, HitTarget::ToggleWorktreeSessions(wt_a2.clone()));
    hit_action(&mut shell, HitTarget::ToggleWorktreeSessions(wt_a2.clone()));
    hit_action(&mut shell, HitTarget::ToggleWorktreeSessions(wt_b1.clone()));

    assert!(shell.projects_collapsed);
    assert!(shell.bots_collapsed);
    assert!(shell.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_a)));
    assert!(!shell.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_b)));
    assert!(!shell.bots.iter().find(|b| b.id == "bot-1").unwrap().collapsed);
    assert!(shell.bots.iter().find(|b| b.id == "bot-2").unwrap().collapsed);
    assert!(!shell.bots.iter().find(|b| b.id == "bot-3").unwrap().collapsed);
    assert!(shell.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_a1)));
    assert!(!shell.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_a2)));
    assert!(shell.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_b1)));

    // 刷新路径 1：sync_bots_from_root 发现新 Bot，旧 Bot 折叠状态保持不变，新 Bot 沿用默认折叠。
    std::fs::create_dir_all(bots_root.join("bot-4")).unwrap();
    std::fs::write(
        bots_root.join("bot-4/bot.json"),
        r#"{"id":"bot-4","name":"Bot 4","agent":"codex"}"#,
    )
    .unwrap();
    shell.sync_bots_from_root(false);
    assert!(!shell.bots.iter().find(|b| b.id == "bot-1").unwrap().collapsed);
    assert!(shell.bots.iter().find(|b| b.id == "bot-2").unwrap().collapsed);
    assert!(!shell.bots.iter().find(|b| b.id == "bot-3").unwrap().collapsed);
    assert!(shell.bots.iter().find(|b| b.id == "bot-4").unwrap().collapsed);

    // 刷新路径 2：运行时快照刷新（poll_runtime_events）新增 bot-5，既有手动状态逐项不变。
    let mut runtime = RuntimeClient::start_in_process(
        RuntimeConfig {
            state_path: None,
            host_managed_dispatch: true,
        },
        || {},
    );
    let mut refreshed_bots = shell.bot_records.clone();
    refreshed_bots.push(make_test_bot("bot-5", "Bot 5"));
    runtime
        .send(RuntimeCommand::SaveBots(refreshed_bots.clone()))
        .unwrap();
    runtime.send(RuntimeCommand::Ping).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while runtime.snapshot().bots.len() < 5 {
        assert!(Instant::now() < deadline, "timed out waiting for SaveBots");
        std::thread::sleep(Duration::from_millis(10));
    }
    shell.runtime = runtime;
    shell_action(&mut shell, |shell, ctx| {
        let _ = shell.pump_runtime(ctx);
    });
    assert!(shell.projects_collapsed);
    assert!(shell.bots_collapsed);
    assert!(shell.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_a)));
    assert!(!shell.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_b)));
    assert!(!shell.bots.iter().find(|b| b.id == "bot-1").unwrap().collapsed);
    assert!(shell.bots.iter().find(|b| b.id == "bot-2").unwrap().collapsed);
    assert!(!shell.bots.iter().find(|b| b.id == "bot-3").unwrap().collapsed);
    assert!(shell.bots.iter().find(|b| b.id == "bot-4").unwrap().collapsed);
    assert!(shell.bots.iter().find(|b| b.id == "bot-5").unwrap().collapsed);
    assert!(shell.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_a1)));
    assert!(!shell.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_a2)));
    assert!(shell.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_b1)));
    shell.runtime.shutdown();

    // 重启：仅带 bot-1/bot-2 启动，随后经刷新同步到 bot-3，验证重启及延迟刷新后逐项一致。
    let restart_runtime = RuntimeClient::start_in_process(
        RuntimeConfig {
            state_path: None,
            host_managed_dispatch: true,
        },
        || {},
    );
    let mut restarted = WincAdeShell::with_runtime_snapshot_with_prefs(
        AppWake::Noop,
        restart_runtime,
        make_snapshot(vec![
            make_test_bot("bot-1", "Bot 1"),
            make_test_bot("bot-2", "Bot 2"),
        ]),
        Some(prefs_path),
    );
    assert!(restarted.projects_collapsed);
    assert!(restarted.bots_collapsed);
    assert!(restarted.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_a)));
    assert!(!restarted.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_b)));
    assert!(!restarted.bots.iter().find(|b| b.id == "bot-1").unwrap().collapsed);
    assert!(restarted.bots.iter().find(|b| b.id == "bot-2").unwrap().collapsed);
    assert!(restarted.bots.iter().find(|b| b.id == "bot-4").unwrap().collapsed);
    assert!(restarted.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_a1)));
    assert!(!restarted.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_a2)));
    assert!(restarted.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_b1)));

    // bot-3 在重启后通过运行时刷新到达，仍按 Bot ID 恢复已保存的展开偏好。
    restarted
        .runtime
        .send(RuntimeCommand::SaveBots(initial_bots))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while restarted.runtime.snapshot().bots.len() < 3 {
        assert!(Instant::now() < deadline, "timed out waiting for restarted SaveBots");
        std::thread::sleep(Duration::from_millis(10));
    }
    shell_action(&mut restarted, |shell, ctx| {
        let _ = shell.pump_runtime(ctx);
    });
    assert!(!restarted.bots.iter().find(|b| b.id == "bot-3").unwrap().collapsed);
    restarted.runtime.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn u2_missing_legacy_and_new_items_keep_defaults() {
    let base = std::env::temp_dir().join(format!(
        "ade-u2-tree-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let bots_root = base.join("bots");
    let prefs_path = base.join("ade-nav-tree.json");
    std::fs::create_dir_all(&bots_root).unwrap();

    let repo_old = base.join("repo-old");
    let repo_new = base.join("repo-new");
    let wt_old = base.join("wt-old");
    let wt_new = base.join("wt-new");

    let mut snapshot = RuntimeSnapshot::default();
    snapshot.ui.bots_root = Some(bots_root.clone());
    snapshot.ui.bots_repo_url = Some("https://example.com/bots.git".into());
    snapshot.ui.bots_auto_sync = false;
    snapshot.projects = vec![make_test_project(&repo_old, "repo-old", 1)];
    snapshot.bots = vec![make_test_bot("bot-old", "Old Bot")];

    // 1) 无记录文件时，全部沿用默认状态。
    let mut shell = WincAdeShell::with_runtime_snapshot_with_prefs(
        AppWake::Noop,
        RuntimeClient::new(),
        snapshot.clone(),
        Some(prefs_path.clone()),
    );
    assert!(!shell.bots_collapsed);
    assert!(!shell.projects_collapsed);
    assert!(shell.collapsed_projects.is_empty());
    assert!(shell.expanded_worktrees.is_empty());
    assert!(shell.bots[0].collapsed);

    // 手动修改已有项后落盘。
    hit_action(&mut shell, HitTarget::ToggleProject(repo_old.clone()));
    hit_action(&mut shell, HitTarget::ToggleBot("bot-old".into()));
    hit_action(&mut shell, HitTarget::ToggleWorktreeSessions(wt_old.clone()));

    // 2) 重启并加入新增项目、新增 Bot、新增 worktree：旧项保留偏好，新增项沿用默认。
    snapshot
        .projects
        .push(make_test_project(&repo_new, "repo-new", 2));
    snapshot.bots.push(make_test_bot("bot-new", "New Bot"));
    let restarted = WincAdeShell::with_runtime_snapshot_with_prefs(
        AppWake::Noop,
        RuntimeClient::new(),
        snapshot.clone(),
        Some(prefs_path.clone()),
    );
    assert!(!restarted.bots_collapsed);
    assert!(!restarted.projects_collapsed);
    assert!(restarted.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_old)));
    assert!(!restarted.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_new)));
    assert!(!restarted.bots.iter().find(|b| b.id == "bot-old").unwrap().collapsed);
    assert!(restarted.bots.iter().find(|b| b.id == "bot-new").unwrap().collapsed);
    assert!(restarted.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_old)));
    assert!(!restarted.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_new)));

    // 3) 旧版不完整配置文件：缺失字段沿用默认，不报错。
    std::fs::write(&prefs_path, r#"{"version":1}"#).unwrap();
    let legacy = WincAdeShell::with_runtime_snapshot_with_prefs(
        AppWake::Noop,
        RuntimeClient::new(),
        snapshot,
        Some(prefs_path),
    );
    assert!(!legacy.bots_collapsed);
    assert!(!legacy.projects_collapsed);
    assert!(legacy.collapsed_projects.is_empty());
    assert!(legacy.expanded_worktrees.is_empty());
    assert!(legacy.bots.iter().all(|b| b.collapsed));

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn u1_u2_temporary_expands_do_not_overwrite_manual_preferences() {
    let base = std::env::temp_dir().join(format!(
        "ade-u1-temp-expand-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let bots_root = base.join("bots");
    let prefs_path = base.join("ade-nav-tree.json");
    std::fs::create_dir_all(&bots_root).unwrap();

    let repo_collapsed = base.join("repo-collapsed");
    let repo_other = base.join("repo-other");
    let wt_default = base.join("wt-default");
    let wt_manual_collapsed = base.join("wt-manual-collapsed");
    let wt_manual_expanded = base.join("wt-manual-expanded");

    let mut snapshot = RuntimeSnapshot::default();
    snapshot.ui.bots_root = Some(bots_root);
    snapshot.ui.bots_repo_url = Some("https://example.com/bots.git".into());
    snapshot.ui.bots_auto_sync = false;
    snapshot.bots = vec![make_test_bot("bot-1", "Bot 1")];

    let mut shell = WincAdeShell::with_runtime_snapshot_with_prefs(
        AppWake::Noop,
        RuntimeClient::new(),
        snapshot.clone(),
        Some(prefs_path.clone()),
    );

    // 建立手动偏好：折叠 Bots 总组、折叠 repo_collapsed、显式折叠 wt_manual_collapsed、显式展开 wt_manual_expanded。
    hit_action(&mut shell, HitTarget::ToggleBotsSection);
    hit_action(&mut shell, HitTarget::ToggleProject(repo_collapsed.clone()));
    hit_action(
        &mut shell,
        HitTarget::ToggleWorktreeSessions(wt_manual_collapsed.clone()),
    );
    hit_action(
        &mut shell,
        HitTarget::ToggleWorktreeSessions(wt_manual_collapsed.clone()),
    );
    hit_action(
        &mut shell,
        HitTarget::ToggleWorktreeSessions(wt_manual_expanded.clone()),
    );

    // 触发各类临时展开：运行中会话自动展开、+WT 临时展开项目、新建 Bot 会话临时展开 Bots/Bot。
    let running_default = ShellAgentSession {
        bot_id: None,
        dispatch_id: Some("d-1".to_owned()),
        worktree: wt_default.clone(),
        backend_key: "codex",
        id: "s-1".to_owned(),
        title: "run-1".to_owned(),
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
    let running_manual_collapsed = ShellAgentSession {
        worktree: wt_manual_collapsed.clone(),
        dispatch_id: Some("d-2".to_owned()),
        id: "s-2".to_owned(),
        ..running_default.clone()
    };
    sync_auto_expanded_worktrees(
        &mut shell.expanded_worktrees,
        &mut shell.auto_expanded_running,
        &[running_default.clone(), running_manual_collapsed],
    );
    assert!(shell.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_default)));
    assert!(
        shell
            .expanded_worktrees
            .iter()
            .any(|p| draw::same_path(p, &wt_manual_collapsed))
    );

    hit_action(&mut shell, HitTarget::ToggleWorktreeInput(repo_collapsed.clone()));
    assert!(!shell.collapsed_projects.iter().any(|p| draw::same_path(p, &repo_collapsed)));

    hit_action(&mut shell, HitTarget::AddBotSession("bot-1".into()));
    assert!(!shell.bots_collapsed);
    assert!(!shell.bots[0].collapsed);

    // 即使在临时展开期间发生其他手动切换并落盘，也不得把临时展开写入持久化偏好。
    hit_action(&mut shell, HitTarget::ToggleProject(repo_other.clone()));

    let restarted = WincAdeShell::with_runtime_snapshot_with_prefs(
        AppWake::Noop,
        RuntimeClient::new(),
        snapshot.clone(),
        Some(prefs_path.clone()),
    );
    assert!(restarted.bots_collapsed);
    assert!(restarted.bots[0].collapsed);
    assert!(
        restarted
            .collapsed_projects
            .iter()
            .any(|p| draw::same_path(p, &repo_collapsed))
    );
    assert!(
        restarted
            .collapsed_projects
            .iter()
            .any(|p| draw::same_path(p, &repo_other))
    );
    assert!(
        !restarted
            .expanded_worktrees
            .iter()
            .any(|p| draw::same_path(p, &wt_default))
    );
    assert!(
        !restarted
            .expanded_worktrees
            .iter()
            .any(|p| draw::same_path(p, &wt_manual_collapsed))
    );
    assert!(
        restarted
            .expanded_worktrees
            .iter()
            .any(|p| draw::same_path(p, &wt_manual_expanded))
    );

    // 运行中自动展开后用户手动收起：同一轮不再弹回，且重启后仍保持折叠。
    let mut shell2 = restarted;
    sync_auto_expanded_worktrees(
        &mut shell2.expanded_worktrees,
        &mut shell2.auto_expanded_running,
        std::slice::from_ref(&running_default),
    );
    assert!(shell2.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_default)));
    hit_action(&mut shell2, HitTarget::ToggleWorktreeSessions(wt_default.clone()));
    sync_auto_expanded_worktrees(
        &mut shell2.expanded_worktrees,
        &mut shell2.auto_expanded_running,
        std::slice::from_ref(&running_default),
    );
    assert!(!shell2.expanded_worktrees.iter().any(|p| draw::same_path(p, &wt_default)));
    let restarted2 = WincAdeShell::with_runtime_snapshot_with_prefs(
        AppWake::Noop,
        RuntimeClient::new(),
        snapshot,
        Some(prefs_path),
    );
    assert!(
        !restarted2
            .expanded_worktrees
            .iter()
            .any(|p| draw::same_path(p, &wt_default))
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn refreshed_worktree_remove_and_reappear_restores_saved_expand_pref() {
    let raw_base = std::env::temp_dir().join(format!(
        "ade-wt-reappear-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&raw_base).unwrap();
    let base = winc_config::files::canonicalize(&raw_base).unwrap_or(raw_base);
    let bots_root = base.join("bots");
    let prefs_path = base.join("ade-nav-tree.json");
    let repo = base.join("repo");
    let wt_expanded = base.join("wt-expanded");
    let wt_collapsed = base.join("wt-collapsed");
    let wt_default = base.join("wt-default");
    let wt_auto = base.join("wt-auto");
    std::fs::create_dir_all(&bots_root).unwrap();
    std::fs::create_dir_all(&repo).unwrap();

    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "test"]);
    git(&["config", "user.email", "test@example.com"]);
    std::fs::write(repo.join("README.md"), "init\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-m", "init"]);
    for branch in ["feat-exp", "feat-col", "feat-def", "feat-auto"] {
        git(&["branch", branch]);
    }
    let add_worktrees = || {
        git(&["worktree", "add", wt_expanded.to_str().unwrap(), "feat-exp"]);
        git(&["worktree", "add", wt_collapsed.to_str().unwrap(), "feat-col"]);
        git(&["worktree", "add", wt_default.to_str().unwrap(), "feat-def"]);
        git(&["worktree", "add", wt_auto.to_str().unwrap(), "feat-auto"]);
    };
    let remove_worktrees = || {
        for wt in [&wt_expanded, &wt_collapsed, &wt_default, &wt_auto] {
            git(&["worktree", "remove", wt.to_str().unwrap()]);
        }
    };
    add_worktrees();

    let runtime = RuntimeClient::start_in_process(
        RuntimeConfig {
            state_path: None,
            host_managed_dispatch: true,
        },
        || {},
    );
    let mut snapshot = RuntimeSnapshot::default();
    snapshot.ui.bots_root = Some(bots_root);
    snapshot.ui.bots_repo_url = Some("https://example.com/bots.git".into());
    snapshot.ui.bots_auto_sync = false;
    snapshot.projects = vec![make_test_project(&repo, "repo", 1)];
    let mut shell = WincAdeShell::with_runtime_snapshot_with_prefs(
        AppWake::Noop,
        runtime,
        snapshot,
        Some(prefs_path.clone()),
    );

    let refresh_and_wait = |shell: &mut WincAdeShell,
                            expected_linked_len: usize,
                            expected_visible_len: usize| {
        shell
            .runtime
            .send(RuntimeCommand::ListWorktrees { repo: repo.clone() })
            .unwrap();
        shell.runtime.send(RuntimeCommand::Ping).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            shell_action(shell, |shell, ctx| {
                let _ = shell.pump_runtime(ctx);
            });
            let snapshot_ready =
                shell.snapshot.worktrees.get(&repo).is_some_and(|wts| {
                    if expected_linked_len == 0 {
                        // 主工作树单独存在时（无 .git/worktrees），git.worktrees() 返回空列表 []；
                        // 若 .git/worktrees 目录仍存在则可能返回仅含主树的单元素列表。
                        wts.is_empty()
                            || (wts.len() == 1 && draw::same_path(&wts[0].path, &repo))
                    } else {
                        wts.len() == expected_linked_len + 1
                            && wts.iter().any(|wt| draw::same_path(&wt.path, &repo))
                    }
                });
            let ready = snapshot_ready
                && shell
                    .visible_worktrees
                    .get(&repo)
                    .is_some_and(|wts| wts.len() == expected_visible_len)
                && shell
                    .snapshot
                    .visible_worktrees
                    .get(&repo)
                    .is_some_and(|wts| wts.len() == expected_visible_len);
            if ready {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for linked={expected_linked_len} visible={expected_visible_len} worktrees; snapshot={:?} visible={:?} snapshot_visible={:?}",
                shell.snapshot.worktrees.get(&repo),
                shell.visible_worktrees.get(&repo),
                shell.snapshot.visible_worktrees.get(&repo)
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let resolve_worktree = |shell: &WincAdeShell, target: &Path| {
        shell
            .snapshot
            .worktrees
            .get(&repo)
            .and_then(|wts| wts.iter().find(|wt| draw::same_path(&wt.path, target)))
            .map(|wt| wt.path.clone())
            .unwrap_or_else(|| {
                panic!(
                    "worktree {} missing from snapshot: {:?}",
                    target.display(),
                    shell.snapshot.worktrees.get(&repo)
                )
            })
    };

    // 1) 首次真实刷新加载主工作树与 4 个附属工作树；无会话时默认仅主工作树可见。
    refresh_and_wait(&mut shell, 4, 1);
    assert!(
        shell
            .visible_worktrees
            .get(&repo)
            .is_some_and(|wts| wts.len() == 1 && draw::same_path(&wts[0], &repo)),
        "first refresh should default visible worktrees to main repo only: {:?}",
        shell.visible_worktrees.get(&repo)
    );
    let wt_expanded_path = resolve_worktree(&shell, &wt_expanded);
    let wt_collapsed_path = resolve_worktree(&shell, &wt_collapsed);
    let wt_default_path = resolve_worktree(&shell, &wt_default);
    let wt_auto_path = resolve_worktree(&shell, &wt_auto);

    // 模拟用户打开工作树菜单并逐项勾选显示 4 个附属工作树（复用运行时返回的真实路径）。
    hit_action(&mut shell, HitTarget::ToggleWorktreeMenu(repo.clone()));
    for wt_path in [
        &wt_expanded_path,
        &wt_collapsed_path,
        &wt_default_path,
        &wt_auto_path,
    ] {
        hit_action(
            &mut shell,
            HitTarget::ToggleWorktreeVisibility(repo.clone(), wt_path.clone()),
        );
    }
    hit_action(&mut shell, HitTarget::ClosePopovers);
    shell.runtime.send(RuntimeCommand::Ping).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        shell_action(&mut shell, |shell, ctx| {
            let _ = shell.pump_runtime(ctx);
        });
        let ready = shell
            .visible_worktrees
            .get(&repo)
            .is_some_and(|wts| wts.len() == 5)
            && shell
                .snapshot
                .visible_worktrees
                .get(&repo)
                .is_some_and(|wts| wts.len() == 5);
        if ready {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for toggled worktrees to become visible; visible={:?} snapshot_visible={:?}",
            shell.visible_worktrees.get(&repo),
            shell.snapshot.visible_worktrees.get(&repo)
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    // 2) 手动展开 wt_expanded，手动折叠 wt_collapsed，wt_default 维持默认，wt_auto 仅运行时临时展开。
    hit_action(
        &mut shell,
        HitTarget::ToggleWorktreeSessions(wt_expanded_path.clone()),
    );
    hit_action(
        &mut shell,
        HitTarget::ToggleWorktreeSessions(wt_collapsed_path.clone()),
    );
    hit_action(
        &mut shell,
        HitTarget::ToggleWorktreeSessions(wt_collapsed_path.clone()),
    );
    let running_auto = ShellAgentSession {
        bot_id: None,
        dispatch_id: Some("d-auto".to_owned()),
        worktree: wt_auto_path.clone(),
        backend_key: "codex",
        id: "s-auto".to_owned(),
        title: "auto".to_owned(),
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
    sync_auto_expanded_worktrees(
        &mut shell.expanded_worktrees,
        &mut shell.auto_expanded_running,
        &[running_auto],
    );
    assert!(
        shell
            .expanded_worktrees
            .iter()
            .any(|p| draw::same_path(p, &wt_expanded))
    );
    assert!(
        shell
            .expanded_worktrees
            .iter()
            .any(|p| draw::same_path(p, &wt_auto))
    );
    assert!(
        !shell
            .expanded_worktrees
            .iter()
            .any(|p| draw::same_path(p, &wt_collapsed))
    );
    assert!(
        !shell
            .expanded_worktrees
            .iter()
            .any(|p| draw::same_path(p, &wt_default))
    );

    // 3) 真实移除工作树并刷新：可见列表与内存展开集合均清除，磁盘偏好仍保留 wt_expanded。
    remove_worktrees();
    refresh_and_wait(&mut shell, 0, 1);
    assert!(
        shell
            .visible_worktrees
            .get(&repo)
            .is_some_and(|wts| wts.len() == 1 && draw::same_path(&wts[0], &repo))
    );
    assert!(
        !shell
            .expanded_worktrees
            .iter()
            .any(|p| draw::same_path(p, &wt_expanded))
    );
    assert!(
        !shell
            .expanded_worktrees
            .iter()
            .any(|p| draw::same_path(p, &wt_auto))
    );
    assert_eq!(
        nav_tree_prefs::NavTreePrefs::load(&prefs_path).worktree_expanded(&wt_expanded),
        Some(true)
    );
    assert_eq!(
        nav_tree_prefs::NavTreePrefs::load(&prefs_path).worktree_expanded(&wt_collapsed),
        Some(false)
    );

    // 4) 同路径重新添加工作树并再次真实刷新：当前进程直接恢复已保存的展开偏好，临时/折叠/默认项保持折叠。
    add_worktrees();
    refresh_and_wait(&mut shell, 4, 5);
    for target in [&repo, &wt_expanded, &wt_collapsed, &wt_default, &wt_auto] {
        assert!(
            shell
                .visible_worktrees
                .get(&repo)
                .is_some_and(|wts| wts.iter().any(|p| draw::same_path(p, target))),
            "expected {} in visible_worktrees after reappear: {:?}",
            target.display(),
            shell.visible_worktrees.get(&repo)
        );
    }
    assert!(
        shell
            .expanded_worktrees
            .iter()
            .any(|p| draw::same_path(p, &wt_expanded)),
        "reappeared worktree should restore saved expanded preference without restart"
    );
    assert!(
        !shell
            .expanded_worktrees
            .iter()
            .any(|p| draw::same_path(p, &wt_collapsed))
    );
    assert!(
        !shell
            .expanded_worktrees
            .iter()
            .any(|p| draw::same_path(p, &wt_default))
    );
    assert!(
        !shell
            .expanded_worktrees
            .iter()
            .any(|p| draw::same_path(p, &wt_auto))
    );

    shell.runtime.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn save_nav_tree_prefs_failure_emits_notice() {
    let base = std::env::temp_dir().join(format!(
        "ade-nav-tree-save-err-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let bots_root = base.join("bots");
    std::fs::create_dir_all(&bots_root).unwrap();
    // 用普通文件占据父路径，确保 save() 在任何权限下都会稳定失败。
    let blocking_file = base.join("not-a-dir");
    std::fs::write(&blocking_file, "block").unwrap();
    let unwritable_prefs = blocking_file.join("ade-nav-tree.json");
    let wt = base.join("wt");

    let mut snapshot = RuntimeSnapshot::default();
    snapshot.ui.bots_root = Some(bots_root);
    snapshot.ui.bots_repo_url = Some("https://example.com/bots.git".into());
    snapshot.ui.bots_auto_sync = false;

    let mut shell = WincAdeShell::with_runtime_snapshot_with_prefs(
        AppWake::Noop,
        RuntimeClient::new(),
        snapshot,
        Some(unwritable_prefs),
    );

    struct Clipboard;
    impl winc_app::shell::ShellClipboard for Clipboard {
        fn get_text(&mut self) -> Option<String> {
            None
        }
        fn set_text(&mut self, _: String) {}
    }
    let mut clipboard = Clipboard;
    let mut actions = winc_app::shell::HostActions::default();
    shell.handle_hit(
        HitTarget::ToggleWorktreeSessions(wt.clone()),
        &mut HostContext {
            viewport: (1200.0, 800.0),
            scale_factor: 1.0,
            controls_left_inset: 0.0,
            controls_right_inset: 0.0,
            palette: &winc_theme::DARK,
            fonts: Default::default(),
            clipboard: &mut clipboard,
            agent_sessions: &[],
            agent_client_order: &[],
            agent_quotas: &[],
            editor_lock: None,
            git: Default::default(),
            proxy: None,
            actions: &mut actions,
        },
    );
    assert!(
        shell
            .expanded_worktrees
            .iter()
            .any(|p| draw::same_path(p, &wt))
    );
    assert!(
        actions
            .notices
            .iter()
            .any(|msg| msg.contains("导航树偏好保存失败")),
        "expected save failure notice, got: {:?}",
        actions.notices
    );

    let _ = std::fs::remove_dir_all(&base);
}

