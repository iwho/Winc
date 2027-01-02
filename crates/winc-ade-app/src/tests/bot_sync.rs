//! Bot 同步设置、草稿校验、自动/手动同步与错误提示测试。

use super::*;

#[test]
fn bot_sync_errors_have_actionable_chinese_messages() {
    for (error, expected) in [
        (BotSyncError::InvalidUrl("-bad".into()), "仓库地址无效"),
        (BotSyncError::DirectoryNotEmptyNotRepo, "目录非空"),
        (
            BotSyncError::RemoteMismatch {
                current: "old".into(),
                expected: "new".into(),
            },
            "仓库绑定不一致",
        ),
        (
            BotSyncError::SensitiveContent {
                path: "secret.txt".into(),
                reason: "token".into(),
            },
            "敏感内容",
        ),
        (BotSyncError::Conflict("rebase".into()), "手动解决"),
        (
            BotSyncError::GitFailed {
                op: "pull",
                detail: "offline".into(),
            },
            "系统凭据",
        ),
    ] {
        let message = format_bot_sync_error(&error);
        assert!(message.contains(expected), "{message}");
        assert!(!message.contains("BotSyncError"));
    }
    assert!(
        format_bot_sync_error(&BotSyncError::SensitiveContent {
            path: "secret.txt".into(),
            reason: "token".into()
        })
        .contains("secret.txt")
    );
}

#[test]
fn bot_sync_draft_validates_and_normalizes_urls() {
    assert_eq!(sync_draft("   ").validated_url(), Ok(None));
    for raw in [
        "-bad",
        "ftp://example.com/bots",
        "https://",
        "https://token@example.com/bots.git",
        "ssh://git:password@example.com/bots.git",
        "https://example.com/bots.git?token=secret",
    ] {
        assert!(sync_draft(raw).validated_url().is_err(), "{raw}");
    }
    for raw in [
        "https://example.com/bots.git",
        "git@example.com:bots.git",
        "file:///tmp/bots.git",
    ] {
        assert_eq!(
            sync_draft(&format!("  {raw}  ")).validated_url(),
            Ok(Some(raw.into()))
        );
    }
    let mut shell = sync_test_shell();
    let before = shell.current_ui_prefs();
    shell.bot_sync_modal = Some(sync_draft("-bad"));
    shell.save_bot_sync_modal();
    assert!(shell.bot_sync_modal.as_ref().unwrap().error.is_some());
    assert_eq!(shell.current_ui_prefs(), before);
    assert!(!shell.bot_sync_in_flight);
}

#[test]
fn current_ui_prefs_carries_all_bot_sync_settings() {
    let shell = sync_test_shell();
    let prefs = shell.current_ui_prefs();
    assert_eq!(prefs.bots_root, shell.bots_root);
    assert_eq!(
        prefs.bots_repo_url.as_deref(),
        Some("https://example.com/bots.git")
    );
    assert!(!prefs.bots_auto_sync);
    assert_eq!(prefs, shell.snapshot.ui);
    assert!(
        !shell.active_bots_root().exists(),
        "startup must preserve an empty clone destination"
    );
}

#[test]
fn saving_empty_url_uses_local_mode_and_persists_settings() {
    let mut shell = sync_test_shell();
    let root = shell.active_bots_root();
    let mut draft = sync_draft("   ");
    draft.root = Some(root.clone());
    draft.auto_sync = true;
    shell.bot_sync_modal = Some(draft);
    shell.save_bot_sync_modal();
    assert!(shell.bot_sync_modal.is_none());
    assert_eq!(shell.bots_root, Some(root));
    assert!(shell.bots_repo_url.is_none());
    assert!(shell.bots_auto_sync);
    assert!(!shell.bot_sync_in_flight);
    assert_eq!(shell.current_ui_prefs(), shell.snapshot.ui);
    assert_eq!(shell.bot_sync_status.as_deref(), Some("本地共享目录模式"));
}

#[test]
fn bots_folder_pick_only_changes_open_draft() {
    let mut shell = sync_test_shell();
    let before = shell.current_ui_prefs();
    shell.pending_folder = Some(FolderPurpose::BotsRoot);
    shell.bot_sync_modal = Some(sync_draft(""));
    assert!(shell.accept_bots_folder(Some(Path::new("picked-bots"))));
    assert_eq!(
        shell.bot_sync_modal.as_ref().unwrap().root,
        Some(PathBuf::from("picked-bots"))
    );
    assert_eq!(shell.current_ui_prefs(), before);
    assert_eq!(shell.snapshot.ui, before);
    shell.pending_folder = Some(FolderPurpose::BotsRoot);
    assert!(shell.accept_bots_folder(None));
    assert_eq!(
        shell.bot_sync_modal.as_ref().unwrap().root,
        Some(PathBuf::from("picked-bots"))
    );
    shell.bot_sync_modal = None;
    shell.pending_folder = Some(FolderPurpose::BotsRoot);
    assert!(shell.accept_bots_folder(Some(Path::new("late-result"))));
    shell.pending_folder = Some(FolderPurpose::Project);
    assert!(!shell.accept_bots_folder(Some(Path::new("project"))));
    assert!(matches!(shell.pending_folder, Some(FolderPurpose::Project)));
    assert_eq!(shell.current_ui_prefs(), before);
}

#[test]
fn saving_sync_settings_while_busy_preserves_draft_and_preferences() {
    let mut shell = sync_test_shell();
    let before = shell.current_ui_prefs();
    shell.bot_sync_modal = Some(sync_draft("https://example.com/other.git"));
    shell.bot_sync_in_flight = true;
    shell.save_bot_sync_modal();
    assert!(shell.bot_sync_modal.is_some());
    assert_eq!(shell.current_ui_prefs(), before);
}

#[test]
fn automatic_bot_sync_respects_disabled_busy_and_throttle() {
    let mut shell = sync_test_shell();
    shell.maybe_auto_sync_bots();
    assert!(!shell.bot_sync_in_flight);
    shell.bots_auto_sync = true;
    shell.bot_sync_last_started = Some(Instant::now());
    shell.bot_sync_dirty = true;
    shell.maybe_auto_sync_bots();
    assert!(!shell.bot_sync_in_flight);
    assert!(
        shell.bot_sync_dirty,
        "throttling must keep unsynced edits queued"
    );
    shell.bot_sync_in_flight = true;
    shell.bot_sync_last_started = None;
    shell.maybe_auto_sync_bots();
    assert!(shell.bot_sync_rx.try_recv().is_err());
}

#[test]
fn bot_sync_completion_reports_failures_and_clears_busy_state() {
    let mut shell = sync_test_shell();
    shell.bot_sync_in_flight = true;
    shell.start_bot_sync(); // A repeated click must not start another task.
    assert!(shell.bot_sync_rx.try_recv().is_err());
    shell
        .bot_sync_tx
        .send(BotSyncResult {
            root: shell.active_bots_root(),
            url: shell.bots_repo_url.clone().unwrap(),
            result: Err(BotSyncError::Conflict("test".into())),
        })
        .unwrap();
    assert!(shell.drain_bot_sync());
    assert!(!shell.bot_sync_in_flight);
    assert!(shell.bot_sync_status.as_ref().unwrap().contains("冲突"));
    assert_eq!(shell.runtime_notices.last(), shell.bot_sync_status.as_ref());
    assert!(!shell.drain_bot_sync());
}


#[test]
fn modal_refresh_syncs_repo_with_auto_sync_off_and_reports_real_failure() {
    let mut shell = sync_test_shell();
    let missing = shell.active_bots_root().with_extension("missing-remote");
    shell.bots_repo_url = Some(format!(
        "file:///{}",
        missing.display().to_string().replace('\\', "/")
    ));
    assert_eq!(shell.bot_sync_view_text().1, "尚未同步");
    assert_eq!(shell.bot_sync_view_text().2, "尚未同步");
    // Open the window from the header icon, then click refresh inside the modal.
    hit_action(&mut shell, HitTarget::PickBotsRoot);
    assert!(shell.bot_sync_modal.is_some());
    shell.last_hits = vec![HitRegion {
        rect: Rect::new(0.0, 0.0, 10.0, 10.0),
        target: HitTarget::RefreshBotsFromRoot,
    }];
    shell.hover = (5.0, 5.0);
    let press = WindowEvent::MouseInput {
        device_id: winit::event::DeviceId::dummy(),
        state: ElementState::Pressed,
        button: MouseButton::Left,
    };
    shell_action(&mut shell, |shell, ctx| {
        shell.on_window_event(ctx, &press);
    });
    assert!(shell.bot_sync_in_flight, "modal refresh must start a sync");
    assert!(!shell.bots_auto_sync);
    assert_eq!(shell.bot_sync_view_text().1, "同步中...");
    hit_action(&mut shell, HitTarget::RefreshBotsFromRoot);
    wait_for_real_sync_result(&mut shell);
    assert!(
        shell.bot_sync_rx.try_recv().is_err(),
        "a second click while busy must not start another sync"
    );
    assert!(!shell.bot_sync_in_flight);
    assert!(shell.bot_sync_modal.is_some(), "window stays open");
    assert_eq!(shell.bot_sync_phase, BotSyncPhase::Failed);
    assert!(shell.bot_sync_last_success.is_none());
    assert_eq!(shell.bot_sync_view_text().1, "同步失败");
    assert_eq!(shell.bot_sync_view_text().2, "尚未同步");
}

#[test]
fn stale_sync_result_from_previous_config_is_not_reported_as_success() {
    let mut shell = sync_test_shell();
    let old_url = shell.bots_repo_url.clone().unwrap();
    let old_root = shell.active_bots_root();
    shell.bot_sync_phase = BotSyncPhase::Succeeded;
    shell.bot_sync_last_success = Some(SystemTime::now());
    shell.bots_repo_url = Some("https://example.com/new.git".into());
    shell.bot_sync_phase = BotSyncPhase::Idle;
    shell.bot_sync_last_success = None;
    shell
        .bot_sync_tx
        .send(BotSyncResult {
            root: old_root,
            url: old_url,
            result: Ok(BotSyncOutcome {
                cloned: false,
                pulled: true,
                committed: false,
                pushed: false,
                message: String::new(),
            }),
        })
        .unwrap();
    assert!(shell.drain_bot_sync());
    assert_eq!(shell.bot_sync_phase, BotSyncPhase::Idle);
    assert!(shell.bot_sync_last_success.is_none());
    assert!(shell.bot_sync_status.as_ref().unwrap().contains("旧配置"));
}

#[test]
fn changing_sync_config_clears_previous_success_and_local_scan_records_time() {
    let mut shell = sync_test_shell();
    shell.bot_sync_phase = BotSyncPhase::Succeeded;
    shell.bot_sync_last_success = Some(SystemTime::now() - Duration::from_secs(600));
    let missing = shell.active_bots_root().with_extension("other-remote");
    let mut draft = sync_draft(&format!(
        "file:///{}",
        missing.display().to_string().replace('\\', "/")
    ));
    draft.root = shell.bots_root.clone();
    shell.bot_sync_modal = Some(draft);
    shell.save_bot_sync_modal();
    assert!(shell.bot_sync_in_flight);
    assert!(
        shell.bot_sync_last_success.is_none(),
        "new repo starts unsynced"
    );
    assert_eq!(shell.bot_sync_view_text().2, "尚未同步");
    wait_for_real_sync_result(&mut shell);
    assert_eq!(shell.bot_sync_phase, BotSyncPhase::Failed);

    let mut draft = sync_draft("");
    draft.root = shell.bots_root.clone();
    shell.bot_sync_modal = Some(draft);
    shell.save_bot_sync_modal();
    assert!(shell.bots_repo_url.is_none());
    assert_eq!(shell.bot_sync_phase, BotSyncPhase::Succeeded);
    let (policy, phase, last, label) = shell.bot_sync_view_text();
    assert!(policy.contains("本地共享目录"));
    assert_eq!(phase, "扫描完成");
    assert_eq!(last, "刚刚", "old 10-minute success must be replaced");
    assert_eq!(label, "立即扫描");
    // Manual scan via the shared refresh target also records completion.
    shell.bot_sync_last_success = None;
    hit_action(&mut shell, HitTarget::RefreshBotsFromRoot);
    assert!(shell.bot_sync_last_success.is_some());
    assert!(!shell.bot_sync_in_flight);
}

