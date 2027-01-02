//! `winc-ade-app` 单元测试与共享夹具。

use super::*;

mod bot_data;
mod bot_sync;
mod delivery;
mod navigation;
mod shell_modes;
mod tree_prefs;

fn with_test_context(f: impl FnOnce(&mut HostContext<'_>)) {
    struct Clipboard;
    impl winc_app::shell::ShellClipboard for Clipboard {
        fn get_text(&mut self) -> Option<String> {
            None
        }
        fn set_text(&mut self, _: String) {}
    }
    let mut clipboard = Clipboard;
    let mut actions = winc_app::shell::HostActions::default();
    f(&mut HostContext {
        viewport: (1440.0, 900.0),
        scale_factor: 1.0,
        controls_left_inset: 0.0,
        controls_right_inset: 132.0,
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
    });
}


fn sync_test_shell() -> WincAdeShell {
    let root = std::env::temp_dir().join(format!(
        "ade-sync-ui-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut snapshot = RuntimeSnapshot::default();
    snapshot.ui.bots_root = Some(root);
    snapshot.ui.bots_repo_url = Some("https://example.com/bots.git".into());
    snapshot.ui.bots_auto_sync = false;
    WincAdeShell::with_runtime_snapshot(AppWake::Noop, RuntimeClient::new(), snapshot)
}

fn hit_action(shell: &mut WincAdeShell, hit: HitTarget) -> Option<ShellAgentAction> {
    shell_action(shell, |shell, ctx| shell.handle_hit(hit, ctx))
}

fn shell_action(
    shell: &mut WincAdeShell,
    callback: impl FnOnce(&mut WincAdeShell, &mut HostContext<'_>),
) -> Option<ShellAgentAction> {
    shell_action_with_sessions(shell, &[], callback)
}

fn shell_action_with_sessions(
    shell: &mut WincAdeShell,
    sessions: &[ShellAgentSession],
    callback: impl FnOnce(&mut WincAdeShell, &mut HostContext<'_>),
) -> Option<ShellAgentAction> {
    struct Clipboard;
    impl winc_app::shell::ShellClipboard for Clipboard {
        fn get_text(&mut self) -> Option<String> {
            None
        }
        fn set_text(&mut self, _: String) {}
    }
    let mut clipboard = Clipboard;
    let mut actions = winc_app::shell::HostActions::default();
    callback(
        shell,
        &mut HostContext {
            viewport: (1200.0, 800.0),
            scale_factor: 1.0,
            controls_left_inset: 0.0,
            controls_right_inset: 0.0,
            palette: &winc_theme::DARK,
            fonts: Default::default(),
            clipboard: &mut clipboard,
            agent_sessions: sessions,
            agent_client_order: &[],
            agent_quotas: &[],
            editor_lock: None,
            git: Default::default(),
            proxy: None,
            actions: &mut actions,
        },
    );
    actions.agent_action
}


fn sync_draft(raw: &str) -> BotSyncModalDraft {
    let mut url = TextField::default();
    url.set_text(raw);
    BotSyncModalDraft {
        panel: Panel::default(),
        url,
        root: None,
        auto_sync: false,
        error: None,
    }
}


fn wait_for_real_sync_result(shell: &mut WincAdeShell) {
    let result = shell
        .bot_sync_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("background sync must report completion");
    shell.bot_sync_tx.send(result).unwrap();
    assert!(shell.drain_bot_sync());
}


fn test_wt(path: &str, branch: &str) -> WorktreeRecord {
    WorktreeRecord {
        path: PathBuf::from(path),
        branch: Some(branch.to_owned()),
        oid: None,
        locked: false,
        prunable: false,
    }
}


fn sample_session(
    worktree: &Path,
    bot_id: Option<&str>,
    id: &str,
    active: bool,
    selected_in_worktree: bool,
    order: u64,
) -> ShellAgentSession {
    ShellAgentSession {
        bot_id: bot_id.map(str::to_owned),
        dispatch_id: None,
        worktree: worktree.to_path_buf(),
        backend_key: "codex",
        id: id.to_owned(),
        title: id.to_owned(),
        active,
        selected_in_worktree,
        running: false,
        waiting: false,
        failed: false,
        error_code: None,
        retry_at: None,
        completed_at: None,
        order,
    }
}


fn make_test_bot(id: &str, name: &str) -> BotRecord {
    BotRecord {
        id: id.to_owned(),
        name: name.to_owned(),
        avatar: None,
        color: None,
        backend: Backend::Codex,
        workspace_dir: None,
        system_prompt: String::new(),
        memory_enabled: true,
        sessions: Vec::new(),
        created_at: 0,
    }
}

fn make_test_project(
    root: &Path,
    name: &str,
    last_opened_at: u32,
) -> winc_ade_runtime::ProjectRecord {
    let json = winc_config::Json::object([(
        "projects",
        winc_config::Json::Array(vec![winc_config::Json::object([
            (
                "root",
                winc_config::Json::String(root.to_string_lossy().into_owned()),
            ),
            ("name", winc_config::Json::String(name.to_owned())),
            (
                "lastOpenedAt",
                winc_config::Json::Number(f64::from(last_opened_at)),
            ),
        ])]),
    )]);
    winc_ade_runtime::store::decode_state(&json)
        .expect("decode test project")
        .projects
        .pop()
        .expect("decoded project record")
}


fn make_test_item(id: &str, from: &str, to: &str, status: BotItemStatus) -> BotItemRecord {
    BotItemRecord {
        id: id.to_owned(),
        from_bot: from.to_owned(),
        to_bot: to.to_owned(),
        worktree: None,
        branch: None,
        kind: winc_ade_runtime::BotItemKind::Review,
        status,
        title: format!("Item {id}"),
        verdict: None,
        note: String::new(),
        version: 1,
        created_at: 0,
        updated_at: 0,
    }
}

