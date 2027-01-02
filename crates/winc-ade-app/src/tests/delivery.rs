//! 交付状态机、审批、Diff 与设置往返测试。

use super::*;

#[test]
fn delivery_self_review_auto_then_manual_push() {
    exercise_delivery("low");
}

#[test]
fn delivery_high_requires_confirmation_and_retries_failed_retest() {
    exercise_delivery("high");
}

#[test]
fn delivery_tick_rejects_rust_tests_once() {
    exercise_delivery("script");
}

#[test]
fn delivery_static_resources_and_reviewed_changes() {
    for sample in ["resources", "reviewed", "danger", "stale", "missing"] {
        exercise_delivery(sample)
    }
}

fn exercise_delivery(sample: &str) {
    let risk = if sample == "high" { "high" } else { "low" };
    let code = matches!(sample, "reviewed" | "danger" | "stale" | "missing");
    let independent = code || risk == "high";
    let mut shell = sync_test_shell();
    let dir = std::env::temp_dir().join(format!(
        "ade-fixture-{sample}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let repo = dir.join("repo");
    let run = |cwd: &Path, exe: &str, args: &[&str]| {
        let output = std::process::Command::new(exe)
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{exe} {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    run(&dir, "git", &["init", "-b", "base", "repo"]);
    run(&dir, "git", &["init", "--bare", "remote.git"]);
    let git = |args: &[&str]| run(&repo, "git", args);
    git(&["config", "user.name", "fixture"]);
    git(&["config", "user.email", "test@example.invalid"]);
    git(&["config", "commit.gpgsign", "false"]);
    git(&[
        "remote",
        "add",
        "origin",
        dir.join("remote.git").to_str().unwrap(),
    ]);
    std::fs::create_dir(repo.join("src")).unwrap();
    std::fs::write(
        repo.join("src/lib.rs"),
        r#"#[test] fn verify() {
        assert!(!std::path::Path::new("target/fail-retest").exists());
    }"#,
    )
    .unwrap();
    std::fs::write(repo.join(".gitignore"), "target/").unwrap();
    std::fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname='fixture'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    run(&repo, "cargo", &["generate-lockfile", "--offline"]);
    git(&["add", "."]);
    if code {
        std::fs::write(
            repo.join("src/layout.rs"),
            "fn layout() {\n    let padding = 1;\n}\n",
        )
        .unwrap();
        git(&["add", "."]);
    }
    git(&["commit", "-m", "base"]);
    let base = git(&["rev-parse", "HEAD"]);
    git(&["switch", "-c", "topic"]);
    std::fs::write(repo.join("README.md"), "change").unwrap();
    git(&["add", "."]);
    if sample == "script" {
        std::fs::create_dir(repo.join("tests")).unwrap();
        std::fs::write(
            repo.join("tests/probe.rs"),
            r#"compile_error!("must never run");"#,
        )
        .unwrap();
        git(&["add", "."]);
    }
    if sample == "resources" {
        for (dir, name, content) in [
            ("locales", "zh-CN.ftl", "save = 保存"),
            ("styles", "panel.css", ".panel {\n color: #abc;\n}"),
        ] {
            std::fs::create_dir(repo.join(dir)).unwrap();
            std::fs::write(repo.join(dir).join(name), content).unwrap();
        }
        git(&["add", "."]);
    }
    if code {
        std::fs::write(
            repo.join("src/layout.rs"),
            "fn layout() {\n    let padding = 2;\n}\n",
        )
        .unwrap();
        std::fs::create_dir(repo.join("tests")).unwrap();
        let body = if sample == "danger" {
            "std::process::Command::new(\"sh\").spawn().unwrap();"
        } else {
            "assert_eq!(1, 1);"
        };
        std::fs::write(
            repo.join("tests/layout.rs"),
            format!("#[test]\nfn test_layout() {{\n    {body}\n}}\n"),
        )
        .unwrap();
        git(&["add", "."]);
    }
    git(&["commit", "-m", "docs"]);
    let sha = git(&["rev-parse", "HEAD"]);
    git(&["switch", "base"]);
    let mut item = make_test_item("item-1", "architect", "architect", BotItemStatus::Open);
    item.kind = BotItemKind::Merge;
    let proof = format!(
        r#"{{"sha":"{sha}","risk":"{risk}","tests":true,"build":true,"evidence":"fixture"}}"#
    );
    item.note = format!(
        r#"{{"repo":"{}","source":"topic","target":"base","review":"item-0","proof":{proof}}}"#,
        repo.display().to_string().replace('\\', "\\\\")
    );
    if independent {
        item.to_bot = "reviewer".into();
    }
    let wt = dir.join("topic");
    git(&["worktree", "add", wt.to_str().unwrap(), "topic"]);
    item.worktree = Some(wt.clone());
    item.branch = Some("topic".into());
    let mut review = item.clone();
    review.id = "item-0".into();
    review.kind = BotItemKind::Task;
    review.status = BotItemStatus::Done;
    review.verdict = Some(winc_ade_runtime::BotItemVerdict::Pass);
    review.note = proof;
    if independent {
        review.kind = BotItemKind::Review;
    }
    shell
        .snapshot
        .dispatches
        .push(winc_ade_runtime::DispatchRecord {
            id: "dispatch".into(),
            repo: repo.clone(),
            branch: "topic".into(),
            base_ref: Some("base".into()),
            worktree: wt.clone(),
            backend: Backend::Codex,
            brief: String::new(),
            from_bot: Some("architect".into()),
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: vec![],
            session_id: "worker".into(),
            status: winc_ade_runtime::DispatchStatus::Completed,
            summary: None,
            error_code: None,
            retry_at: None,
            requested_backend: None,
            fallback_reason: None,
            created_at: 0,
            updated_at: 1,
        });
    shell.snapshot.bots.push(BotRecord {
        id: "architect".into(),
        name: "Architect".into(),
        avatar: None,
        color: None,
        backend: Backend::Codex,
        workspace_dir: None,
        system_prompt: String::new(),
        memory_enabled: true,
        sessions: vec![],
        created_at: 0,
    });
    if independent {
        let mut reviewer = shell.snapshot.bots[0].clone();
        reviewer.id = "reviewer".into();
        shell.snapshot.bots.push(reviewer);
    }
    shell.snapshot.items = vec![item, review];
    if code {
        let review = &mut shell.snapshot.items[1];
        review.updated_at = 2;
        let scope = format!(
            r#""dispatch":"dispatch","session":"worker","target":"base","base":"{base}""#
        );
        review.note.pop();
        review
            .note
            .push_str(&format!(r#",{scope},"acceptance":"item-2"}}"#));
        let mut a = review.clone();
        a.id = "item-2".into();
        a.kind = BotItemKind::Task;
        a.to_bot = a.from_bot.clone();
        let accepted = if sample == "stale" { &base } else { &sha };
        a.note = format!(
            r#"{{{scope},"sha":"{accepted}","accepted":true,"validation":"checked fixture results"}}"#
        );
        if sample != "missing" {
            shell.snapshot.items.push(a)
        }
    }
    shell
        .snapshot
        .projects
        .push(winc_ade_runtime::ProjectRecord {
            root: repo.clone(),
            name: "fixture".into(),
            last_opened_at: 0,
            color: None,
            backend: None,
        });
    shell.ledger_path = Some(dir.join("delivery.json"));
    let drain = |shell: &mut WincAdeShell| {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            shell_action(shell, |s, ctx| {
                s.on_wake(ctx);
            });
            if shell.delivery_rx.is_none() {
                break;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    if risk == "low" {
        drain(&mut shell);
        assert!(shell.ledger.entries.is_empty());
        shell.snapshot.bots[0].workspace_dir = Some(repo.clone());
        shell.ledger.settings.0[0] = false;
        drain(&mut shell);
        assert!(shell.ledger.entries.is_empty());
        shell.ledger.settings.0[0] = true;
        let projects = std::mem::take(&mut shell.snapshot.projects);
        drain(&mut shell);
        assert!(shell.ledger.entries.is_empty());
        shell.snapshot.projects = projects;
        shell.snapshot.dispatches[0].status = winc_ade_runtime::DispatchStatus::Failed;
        drain(&mut shell);
        assert!(shell.ledger.entries.is_empty());
        shell.snapshot.dispatches[0].status = winc_ade_runtime::DispatchStatus::Completed;
        drain(&mut shell);
        if code || sample == "resources" {
            let progress = &shell.ledger.entries["item-1"];
            if matches!(sample, "danger" | "missing" | "stale") {
                assert_eq!(git(&["rev-parse", "HEAD"]), base);
                assert!(
                    !progress.merged && progress.error.contains("待人工决策"),
                    "{progress:?}"
                );
            } else {
                assert!(
                    progress.merged && progress.tested && !progress.pushed,
                    "{progress:?}"
                );
                assert_eq!(git(&["rev-parse", "HEAD"]), sha);
            }
            assert!(!wt.join("target").exists() && !repo.join("target").exists());
            std::fs::remove_dir_all(dir).unwrap();
            return;
        }
        if sample == "script" {
            assert_ne!(git(&["rev-parse", "HEAD"]), sha);
            assert!(shell.ledger.entries["item-1"].error.contains("独立审查"));
            assert!(shell.ledger.accepted.is_empty() && !wt.join("target").exists());
            shell.auto_checked.clear();
            shell_action(&mut shell, |s, ctx| s.on_wake(ctx));
            assert!(shell.delivery_rx.is_none());
            std::fs::remove_dir_all(dir).unwrap();
            return;
        }
        assert_eq!(git(&["rev-parse", "HEAD"]), sha);
        assert!(!wt.join("target").exists() && !repo.join("target").exists());
    } else {
        hit_action(&mut shell, HitTarget::DeliveryDiff("item-1".into()));
        assert!(shell.diff_open && shell.right_mode == RightPaneMode::Tools);
        assert_eq!(shell.selected_worktree.as_ref(), Some(&wt));
        drain(&mut shell);
        hit_action(
            &mut shell,
            HitTarget::Deliver("item-1".into(), 1, Some(false)),
        );
        assert!(shell.delivery_rx.is_none());
        assert_ne!(git(&["rev-parse", "HEAD"]), sha);
        hit_action(&mut shell, HitTarget::AcceptDelivery("item-1".into(), 1));
        drain(&mut shell);
    }
    assert!(shell.ledger.accepted.contains_key("item-1"));
    if risk == "high" {
        assert_ne!(git(&["rev-parse", "HEAD"]), sha);
        let marker = repo.join("target/fail-retest");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(&marker, "").unwrap();
        hit_action(
            &mut shell,
            HitTarget::Deliver("item-1".into(), 1, Some(true)),
        );
        drain(&mut shell);
        let failed = &shell.ledger.entries["item-1"];
        assert!(failed.merged && !failed.tested && !failed.pushed && !failed.error.is_empty());
        std::fs::remove_file(marker).unwrap();
        hit_action(
            &mut shell,
            HitTarget::Deliver("item-1".into(), 1, Some(false)),
        );
        drain(&mut shell);
    }
    let progress = &shell.ledger.entries["item-1"];
    assert!(
        progress.merged && progress.tested && !progress.pushed,
        "{progress:?}"
    );
    assert!(git(&["ls-remote", "origin"]).is_empty());
    hit_action(
        &mut shell,
        HitTarget::Deliver("item-1".into(), 1, Some(true)),
    );
    drain(&mut shell);
    assert!(
        Ledger::load(shell.ledger_path.as_ref().unwrap())
            .unwrap()
            .entries["item-1"]
            .pushed
    );
    assert!(git(&["ls-remote", "origin", "refs/heads/base"]).starts_with(&sha));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn delivery_plan_hit_creates_task_and_settings_round_trip() {
    let mut shell = sync_test_shell();
    let dir = shell.snapshot.ui.bots_root.clone().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("delivery.json");
    shell.ledger_path = Some(path.clone());
    hit_action(&mut shell, HitTarget::DeliverySetting(1));
    assert_eq!(
        Ledger::load(&path).unwrap().settings.0,
        [true, true, true, true, true]
    );
    shell.runtime = RuntimeClient::start_in_process(
        RuntimeConfig {
            state_path: None,
            host_managed_dispatch: true,
        },
        || {},
    );
    shell
        .runtime
        .send(RuntimeCommand::CreateBotItem(
            winc_ade_runtime::BotItemRequest {
                from_bot: "dev".into(),
                to_bot: "lead".into(),
                worktree: None,
                branch: None,
                kind: BotItemKind::Plan,
                title: "plan".into(),
                note: "details".into(),
            },
        ))
        .unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while shell.runtime.snapshot().items.is_empty() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    shell.snapshot = shell.runtime.snapshot();
    let id = shell.snapshot.items[0].id.clone();
    hit_action(&mut shell, HitTarget::ApprovePlan(id.clone(), 2));
    hit_action(&mut shell, HitTarget::ApprovePlan(id, 1));
    while shell.runtime.snapshot().items.len() < 2 {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    let snap = shell.runtime.snapshot();
    assert_eq!(snap.items[0].kind, BotItemKind::Task);
    assert_eq!(snap.items[0].to_bot, "dev");
    assert!(
        snap.inbox
            .iter()
            .any(|i| i.session_id == format!("item:{}", snap.items[0].id))
    );
    assert_eq!(snap.items[1].status, BotItemStatus::Done);
    std::fs::remove_dir_all(dir).unwrap();
}
#[test]
fn delivery_navigation_hides_session() {
    let mut shell = sync_test_shell();
    assert!(matches!(
        hit_action(&mut shell, HitTarget::SelectView(MainView::Delivery)),
        Some(ShellAgentAction::Hide)
    ));
    assert_eq!(shell.view, MainView::Delivery);
    let mut i = make_test_item("one", "a", "b", BotItemStatus::Open);
    i.kind = BotItemKind::Merge;
    let mut ledger = Ledger::default();
    let mut plan = i.clone();
    plan.id = "plan".into();
    plan.kind = BotItemKind::Plan;
    plan.to_bot = "a".into();
    let task = make_test_item("review", "a", "b", BotItemStatus::Open);
    assert_eq!(
        pending_counts(&[i.clone(), plan, task]),
        BTreeMap::from([("a".into(), 1), ("b".into(), 1)])
    );
    ledger.entries.entry(i.id.clone()).or_default().merged = true;
    assert!(count_open_items_by_bot(&effective_items(&[i], &ledger)).is_empty());
}
#[test]
fn delivery_dismiss_restore_and_missing_worktree_error() {
    let dir = std::env::temp_dir().join(format!(
        "ade-delivery-dismiss-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let missing_wt = dir.join("deleted-worktree");
    let sha = "a".repeat(40);
    let mut shell = sync_test_shell();
    shell.ledger_path = Some(dir.join("ade-delivery.json"));
    shell.snapshot.projects.push(winc_ade_runtime::ProjectRecord {
        root: repo.clone(),
        name: "repo".into(),
        last_opened_at: 0,
        color: None,
        backend: None,
    });
    let mut merge = make_test_item("item-m", "bot-a", "bot-b", BotItemStatus::Open);
    merge.kind = BotItemKind::Merge;
    merge.worktree = Some(missing_wt.clone());
    merge.branch = Some("topic".into());
    merge.note = format!(
        r#"{{"repo":"{}","source":"topic","target":"main","review":"item-r","proof":{{"sha":"{sha}","risk":"medium","tests":true,"build":true,"evidence":"ok"}}}}"#,
        repo.display()
    );
    shell.snapshot.items.push(merge.clone());
    shell.snapshot.dispatches.push(DispatchRecord {
        id: "d-1".into(),
        repo: repo.clone(),
        branch: "topic".into(),
        base_ref: Some("main".into()),
        worktree: missing_wt,
        backend: Backend::Codex,
        brief: String::new(),
        from_bot: Some("bot-a".into()),
        model: None,
        effort: None,
        permissions: None,
        fallback_backends: vec![],
        session_id: "s-1".into(),
        status: DispatchStatus::Completed,
        summary: None,
        error_code: None,
        retry_at: None,
        requested_backend: None,
        fallback_reason: None,
        created_at: 0,
        updated_at: 1,
    });

    // 1. 缺失工作树点击「查看变更」会持久化错误提示，不会静默失败。
    hit_action(&mut shell, HitTarget::DeliveryDiff("item-m".into()));
    let err = &shell.ledger.entries["item-m"].error;
    assert!(err.contains("不存在") && err.contains("关闭/归档"), "{err}");

    // 2. 点击「关闭/归档」会从待决移除并写入账本。
    hit_action(&mut shell, HitTarget::DismissDelivery("item-m".into(), 1));
    assert!(shell.ledger.dismissed.contains_key("item-m"));
    assert!(!shell.ledger.entries.contains_key("item-m"));
    assert_eq!(
        effective_items(&shell.snapshot.items, &shell.ledger)[0].status,
        BotItemStatus::Done
    );

    // 3. 重新加载账本后仍保持归档状态。
    let reloaded = Ledger::load(shell.ledger_path.as_ref().unwrap()).unwrap();
    assert!(reloaded.is_closed("item-m"));

    // 4. 点击「恢复待决」可无损恢复为待决。
    hit_action(&mut shell, HitTarget::RestoreDelivery("item-m".into()));
    assert!(!shell.ledger.dismissed.contains_key("item-m"));
    assert_eq!(
        effective_items(&shell.snapshot.items, &shell.ledger)[0].status,
        BotItemStatus::Open
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
