//! Read-only schedule definitions; commands, cursors and execution belong to runtime.
use super::*;
use winc_ade_runtime::{ScheduleRunRecord, ScheduleRunStatus, load_bot_schedules};

pub(super) fn status_label(status: &str) -> &str {
    match status {
        "running" => t!("ade-bot-schedule-status-running"),
        "succeeded" => t!("ade-bot-schedule-status-succeeded"),
        "failed" => t!("ade-bot-schedule-status-failed"),
        "skipped_busy" => t!("ade-bot-schedule-status-skipped-busy"),
        other => other,
    }
}

pub(super) fn short_summary(summary: &str) -> String {
    let mut chars = summary
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c });
    let mut text: String = chars.by_ref().take(80).collect();
    if chars.next().is_some() {
        text.push('…');
    }
    text
}

pub(super) fn run_notice(run: &ScheduleRunRecord) -> Option<String> {
    if run.status == ScheduleRunStatus::Running {
        return None;
    }
    let summary = run
        .summary
        .as_deref()
        .map(short_summary)
        .unwrap_or_default();
    Some(t!(
        "ade-bot-schedule-prefix",
        title = run.schedule_title.as_str(),
        status = status_label(run.status.as_key()),
        suffix = if summary.is_empty() { "" } else { " · " },
        hint = summary.as_str(),
    ))
}

impl WincAdeShell {
    fn schedule_home(&self, bot_id: &str) -> Option<PathBuf> {
        let bot = self.bot_records.iter().find(|bot| bot.id == bot_id)?;
        Some(BotHomePaths::from_record(&self.active_bots_root(), bot).home_dir)
    }

    pub(super) fn reload_bot_schedules(&mut self, bot_id: &str) {
        let Some(home) = self.schedule_home(bot_id) else {
            return;
        };
        self.bot_schedules_cache
            .insert(bot_id.to_owned(), load_bot_schedules(&home));
    }

    pub(super) fn reload_all_bot_schedules(&mut self) {
        let ids: Vec<_> = self.bot_records.iter().map(|bot| bot.id.clone()).collect();
        self.bot_schedules_cache.retain(|id, _| ids.contains(id));
        for id in ids {
            self.reload_bot_schedules(&id);
        }
    }

    pub(super) fn request_schedule_reload(&mut self) {
        if let Err(err) = self.runtime.send(RuntimeCommand::ReloadSchedules) {
            self.runtime_notices.push(err.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use winc_ade_runtime::{
        MissedRunPolicy, RuntimeError, RuntimeTransport, ScheduleRunState, ScheduleTriggerKind,
        save_bot_schedules, schedule_run_key,
    };

    #[derive(Default)]
    struct TestState {
        commands: Vec<RuntimeCommand>,
        events: Vec<RuntimeEvent>,
        snapshot: RuntimeSnapshot,
    }
    struct TestTransport(Rc<RefCell<TestState>>);
    impl RuntimeTransport for TestTransport {
        fn send(&mut self, command: RuntimeCommand) -> Result<(), RuntimeError> {
            self.0.borrow_mut().commands.push(command);
            Ok(())
        }
        fn drain_events(&mut self) -> Vec<RuntimeEvent> {
            std::mem::take(&mut self.0.borrow_mut().events)
        }
        fn snapshot(&self) -> RuntimeSnapshot {
            self.0.borrow().snapshot.clone()
        }
        fn shutdown(&mut self) {}
    }

    struct Fixture {
        shell: WincAdeShell,
        state: Rc<RefCell<TestState>>,
        root: PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "ade-schedule-ui-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let mut snapshot = RuntimeSnapshot::default();
            snapshot.ui.bots_root = Some(root.join("bots"));
            snapshot.ui.bots_auto_sync = false;
            snapshot.bots = vec![BotRecord {
                id: "bot".into(),
                name: "Test Bot".into(),
                avatar: None,
                color: None,
                backend: Backend::Codex,
                workspace_dir: None,
                system_prompt: String::new(),
                memory_enabled: true,
                sessions: vec![],
                created_at: 0,
            }];
            let state = Rc::new(RefCell::new(TestState {
                snapshot: snapshot.clone(),
                ..Default::default()
            }));
            let runtime = RuntimeClient::with_transport(Box::new(TestTransport(state.clone())));
            let mut shell = WincAdeShell::with_runtime_snapshot(AppWake::Noop, runtime, snapshot);
            let home = shell.schedule_home("bot").unwrap();
            std::fs::create_dir_all(&home).unwrap();
            save_bot_schedules(
                &home,
                &[ScheduleRecord {
                    id: "daily".into(),
                    title: "日报".into(),
                    prompt: "Summarize".into(),
                    expr: "@every 30m".into(),
                    enabled: true,
                    missed_policy: MissedRunPolicy::Skip,
                }],
            )
            .unwrap();
            shell.reload_all_bot_schedules();
            state.borrow_mut().commands.clear();
            Self { shell, state, root }
        }
        fn run(&self, status: ScheduleRunStatus) -> ScheduleRunRecord {
            ScheduleRunRecord {
                id: "run-1".into(),
                bot_id: "bot".into(),
                schedule_id: "daily".into(),
                schedule_title: "日报".into(),
                trigger: ScheduleTriggerKind::Manual,
                status,
                started_at: 100,
                finished_at: Some(101),
                session_id: None,
                summary: Some("真实执行摘要\n第二行".into()),
                error_code: None,
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn with_context(f: impl FnOnce(&mut HostContext<'_>)) {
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
        });
    }

    #[test]
    fn maintenance_clicks() {
        let mut f = Fixture::new();
        let file = f.shell.schedule_home("bot").unwrap().join("home.log");
        std::fs::write(&file, "sample").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(UNIX_EPOCH)
            .unwrap();
        with_context(|ctx| {
            for hit in [
                HitTarget::PickBotsRoot,
                HitTarget::Maintenance(99),
                HitTarget::Maintenance(0),
                HitTarget::Maintenance(6),
                HitTarget::Maintenance(12),
                HitTarget::Maintenance(12),
            ] {
                f.shell.handle_hit(hit, ctx);
            }
            assert!(file.exists());
            for hit in [HitTarget::Maintenance(6), HitTarget::Maintenance(12)] {
                f.shell.handle_hit(hit, ctx);
            }
            assert!(file.exists());
            assert!(
                f.shell
                    .bot_sync_modal
                    .as_ref()
                    .unwrap()
                    .panel
                    .note
                    .contains("预计释放 6 字节")
            );
            for hit in [HitTarget::Maintenance(12), HitTarget::Maintenance(11)] {
                f.shell.handle_hit(hit, ctx);
            }
        });
        assert!(!file.exists());
        assert!(
            winc_ade_runtime::maintenance::last_cleanup(file.parent().unwrap())
                .ends_with("清理 1/1")
        );
        let label = f.shell.cleanup_label(f.shell.bot_records.first());
        let timestamp = label
            .strip_prefix("上次清理 · ")
            .unwrap()
            .strip_suffix(" 清理 1/1")
            .unwrap();
        assert_eq!(timestamp.len(), 16);
        assert_eq!(f.shell.maintenance.mode, 1);
        with_context(|ctx| {
            for i in [0, 1, 2, 3, 6, 11] {
                f.shell.handle_hit(HitTarget::Maintenance(i), ctx);
            }
        });
        let saved = &f.shell.maintenance;
        assert_eq!(saved.mode, 2);
        assert!(saved.excluded.iter().any(|id| id == "bot"));
        assert!(f.state.borrow().commands.iter().any(|c|matches!(c,RuntimeCommand::SaveUiPreferences(ui) if ui.maintenance.encode()==saved.encode())));
        use winc_ade_runtime::schedule::{
            ScheduleRunRecord, ScheduleRunStatus, ScheduleTriggerKind,
        };
        f.shell.snapshot.schedule_history.push(ScheduleRunRecord {
            id: "sample".into(),
            bot_id: "bot".into(),
            schedule_id: "@memory-sample".into(),
            schedule_title: "记忆梳理".into(),
            trigger: ScheduleTriggerKind::Manual,
            status: ScheduleRunStatus::Failed,
            started_at: 1,
            finished_at: Some(1),
            session_id: None,
            error_code: Some("memory_prepare".into()),
            summary: Some("准备失败（归档错误），可重试".into()),
        });
        assert!(
            f.shell
                .maintenance_label(f.shell.bot_records.first())
                .contains("归档错误），可重试")
        );
        assert!(f.state.borrow().commands.iter().any(|c|matches!(c,RuntimeCommand::RunScheduleNow{bot_id,schedule_id} if bot_id=="bot"&&schedule_id=="@memory")));
    }
    #[test]
    fn clicks_send_atomic_runtime_commands_without_local_writes() {
        let mut f = Fixture::new();
        let path = f.shell.schedule_home("bot").unwrap().join("schedules.json");
        let before = std::fs::read(&path).unwrap();
        with_context(|ctx| {
            for hit in [
                HitTarget::ToggleScheduleEnabled {
                    bot_id: "bot".into(),
                    schedule_id: "daily".into(),
                },
                HitTarget::RunScheduleNow {
                    bot_id: "bot".into(),
                    schedule_id: "daily".into(),
                },
                HitTarget::DeleteSchedule {
                    bot_id: "bot".into(),
                    schedule_id: "daily".into(),
                },
                HitTarget::RefreshSchedules,
            ] {
                f.shell.handle_hit(hit, ctx);
            }
        });
        let state = f.state.borrow();
        assert_eq!(state.commands.len(), 4);
        assert!(
            matches!(&state.commands[0], RuntimeCommand::ToggleScheduleEnabled { bot_id, schedule_id }
            if bot_id == "bot" && schedule_id == "daily")
        );
        assert!(
            matches!(&state.commands[1], RuntimeCommand::RunScheduleNow { bot_id, schedule_id }
            if bot_id == "bot" && schedule_id == "daily")
        );
        assert!(
            matches!(&state.commands[2], RuntimeCommand::DeleteSchedule { bot_id, schedule_id }
            if bot_id == "bot" && schedule_id == "daily")
        );
        assert!(matches!(
            &state.commands[3],
            RuntimeCommand::ReloadSchedules
        ));
        assert_eq!(std::fs::read(path).unwrap(), before);
        assert!(f.shell.snapshot.schedule_runs.is_empty());
        assert!(f.shell.snapshot.schedule_history.is_empty());
    }

    #[test]
    fn schedules_changed_reloads_definitions_read_only_and_redraws() {
        let mut f = Fixture::new();
        let home = f.shell.schedule_home("bot").unwrap();
        let mut definitions = load_bot_schedules(&home);
        definitions[0].title = "新标题".into();
        definitions[0].enabled = false;
        save_bot_schedules(&home, &definitions).unwrap();
        let before = std::fs::read(home.join("schedules.json")).unwrap();
        f.state
            .borrow_mut()
            .events
            .push(RuntimeEvent::SchedulesChanged);
        with_context(|ctx| {
            let (redraw, notices) = f.shell.pump_runtime(ctx);
            assert!(redraw);
            assert!(notices.is_empty());
        });
        assert_eq!(f.shell.bot_schedules_cache["bot"], definitions);
        assert_eq!(std::fs::read(home.join("schedules.json")).unwrap(), before);
        assert!(f.shell.snapshot.schedule_runs.is_empty());
        assert!(f.state.borrow().commands.is_empty()); // no reload feedback loop
    }

    #[test]
    fn run_events_redraw_sync_snapshot_and_only_notify_outcomes() {
        let mut f = Fixture::new();
        for status in [
            ScheduleRunStatus::Running,
            ScheduleRunStatus::Succeeded,
            ScheduleRunStatus::Failed,
            ScheduleRunStatus::SkippedBusy,
        ] {
            let run = f.run(status);
            let cursor = ScheduleRunState {
                last_run_at: Some(100),
                last_status: Some(status.as_key().into()),
                next_run_at: Some(1900),
            };
            {
                let mut state = f.state.borrow_mut();
                state
                    .snapshot
                    .schedule_runs
                    .insert(schedule_run_key("bot", "daily"), cursor.clone());
                state.snapshot.schedule_history = vec![run.clone()];
                state
                    .events
                    .push(RuntimeEvent::ScheduleRunUpdated(run.clone()));
            }
            with_context(|ctx| {
                let (redraw, notices) = f.shell.pump_runtime(ctx);
                assert!(redraw);
                if status == ScheduleRunStatus::Running {
                    assert!(notices.is_empty());
                } else {
                    assert_eq!(notices.len(), 1);
                    assert!(notices[0].contains("[计划] 日报"));
                    assert!(notices[0].contains(status_label(status.as_key())));
                    assert!(notices[0].contains("真实执行摘要 第二行"));
                }
                let (redraw, notices) = f.shell.pump_runtime(ctx);
                assert!(!redraw);
                assert!(notices.is_empty());
            });
            assert_eq!(
                f.shell.snapshot.schedule_runs[&schedule_run_key("bot", "daily")],
                cursor
            );
            assert_eq!(f.shell.snapshot.schedule_history, vec![run]);
        }
    }

    #[test]
    fn shared_directory_refresh_requests_runtime_reload_even_without_bot_changes() {
        let mut f = Fixture::new();
        f.shell.sync_bots_from_root(false);
        assert!(
            f.state
                .borrow()
                .commands
                .iter()
                .any(|command| matches!(command, RuntimeCommand::ReloadSchedules))
        );
    }

    #[test]
    fn schedule_cards_use_snapshot_history_and_keep_buttons_clear_and_scrollable() {
        let mut f = Fixture::new();
        f.shell.right_mode = RightPaneMode::BotPanel;
        f.shell.diff_open = true;
        f.shell.active_bot_id = Some("bot".into());
        f.shell.bot_panel_tab = BotPanelTab::Schedules;
        // Several cards ensure scroll bounds reflect the optional history row.
        let definition = f.shell.bot_schedules_cache["bot"][0].clone();
        for i in 1..6 {
            let mut other = definition.clone();
            other.id = format!("other-{i}");
            f.shell
                .bot_schedules_cache
                .get_mut("bot")
                .unwrap()
                .push(other);
        }
        let mut renderer =
            cpui_render::Renderer::offscreen(1440.0, 900.0, 1.0, winc_theme::DARK.frame_bg)
                .unwrap();
        let bounds = Rect::new(0.0, 0.0, 1440.0, 900.0);
        with_context(|ctx| {
            renderer.draw(|frame| f.shell.draw(ctx, frame, bounds));
            let run_button = |shell: &WincAdeShell| {
                shell.last_hits.iter().find(|h| matches!(
                &h.target, HitTarget::RunScheduleNow { schedule_id, .. } if schedule_id == "daily"
            )).unwrap().rect
            };
            let before = run_button(&f.shell);
            let scroll = f.shell.bot_panel_max_scroll;
            f.shell.snapshot.schedule_history = vec![f.run(ScheduleRunStatus::Succeeded)];
            f.shell.snapshot.schedule_runs.insert(
                schedule_run_key("bot", "daily"),
                ScheduleRunState {
                    last_run_at: Some(100),
                    last_status: Some("succeeded".into()),
                    next_run_at: Some(1900),
                },
            );
            renderer.draw(|frame| f.shell.draw(ctx, frame, bounds));
            assert_eq!(run_button(&f.shell).y, before.y + 24.0);
            assert_eq!(f.shell.bot_panel_max_scroll, scroll + 24.0);
        });
        assert_eq!(status_label("running"), "执行中");
        assert_eq!(status_label("succeeded"), "成功");
        assert_eq!(status_label("failed"), "失败");
        assert_eq!(status_label("skipped_busy"), "忙时跳过");
        assert_eq!(status_label("future"), "future");
        assert_eq!(short_summary(&"中".repeat(100)).chars().count(), 81);
    }
}
