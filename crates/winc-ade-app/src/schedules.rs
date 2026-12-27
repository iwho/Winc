//! Local schedule polling and persistence, independent of provider execution.
//!
//! A 15-second wake and throttle keep idle polling within 30 seconds even when
//! other runtime wakes interleave. Dropping the shell disconnects its timer.
use super::*;
use winc_ade_runtime::{
    PersistedState, collect_due_schedules, load_bot_schedules, load_state, next_run_after,
    save_bot_schedules, save_state, schedule_run_key,
};

impl WincAdeShell {
    pub(super) fn enable_schedule_persistence(&mut self) {
        self.schedule_state_path = ade_state_path();
        self.load_schedule_runs();
        self.reload_all_bot_schedules();
    }

    fn checkpoint_path(&self) -> Option<PathBuf> {
        Some(
            self.schedule_state_path
                .as_ref()?
                .with_file_name("ade-schedule-state.json"),
        )
    }

    fn load_schedule_runs(&mut self) {
        let Some(path) = self.schedule_state_path.as_ref() else {
            return;
        };
        // The runtime has no schedule-state command and owns ade-state.json while
        // alive. A checkpoint prevents its subsequent saves from losing our runs.
        let checkpoint = self.checkpoint_path().expect("state path exists");
        let source = if checkpoint.exists() {
            &checkpoint
        } else {
            path
        };
        match load_state(source) {
            Ok(state) => self.schedule_runs = state.schedule_runs,
            Err(err) => self.runtime_notices.push(err),
        }
    }

    pub(super) fn persist_schedule_runs(&mut self) {
        let Some(path) = self.checkpoint_path() else {
            return;
        };
        let state = PersistedState {
            schedule_runs: self.schedule_runs.clone(),
            ..PersistedState::default()
        };
        if let Err(err) = save_state(&path, &state) {
            self.runtime_notices
                .push(format!("保存计划运行态失败：{err}"));
        }
    }

    pub(super) fn merge_schedule_runs_on_exit(&mut self) {
        let Some(path) = self.schedule_state_path.as_ref() else {
            return;
        };
        // Only called after the in-process runtime has joined its worker.
        let result = load_state(path).and_then(|mut state| {
            state.schedule_runs = self.schedule_runs.clone();
            save_state(path, &state)
        });
        if let Err(err) = result {
            self.runtime_notices.push(err);
        }
    }

    fn schedule_home(&self, bot_id: &str) -> Option<PathBuf> {
        let bot = self.bot_records.iter().find(|bot| bot.id == bot_id)?;
        Some(BotHomePaths::from_record(&self.active_bots_root(), bot).home_dir)
    }

    pub(super) fn reload_bot_schedules(&mut self, bot_id: &str) {
        let Some(home) = self.schedule_home(bot_id) else {
            return;
        };
        let schedules = load_bot_schedules(&home);
        let now = now_secs();
        for schedule in &schedules {
            let run = self
                .schedule_runs
                .entry(schedule_run_key(bot_id, &schedule.id))
                .or_default();
            if !schedule.enabled {
                run.next_run_at = None;
            } else if run.next_run_at.is_none() {
                run.next_run_at = next_run_after(&schedule.expr, now);
            }
        }
        self.bot_schedules_cache
            .insert(bot_id.to_owned(), schedules);
    }

    pub(super) fn reload_all_bot_schedules(&mut self) {
        let ids: Vec<_> = self.bot_records.iter().map(|bot| bot.id.clone()).collect();
        self.bot_schedules_cache.retain(|id, _| ids.contains(id));
        for id in ids {
            self.reload_bot_schedules(&id);
        }
        self.persist_schedule_runs();
    }

    pub(super) fn toggle_schedule_enabled(&mut self, bot_id: &str, schedule_id: &str) {
        let Some(home) = self.schedule_home(bot_id) else {
            return;
        };
        let Some(mut schedules) = self.bot_schedules_cache.get(bot_id).cloned() else {
            return;
        };
        let Some(schedule) = schedules.iter_mut().find(|s| s.id == schedule_id) else {
            return;
        };
        schedule.enabled = !schedule.enabled;
        let next = if schedule.enabled {
            next_run_after(&schedule.expr, now_secs())
        } else {
            None
        };
        if let Err(err) = save_bot_schedules(&home, &schedules) {
            self.runtime_notices.push(format!("保存计划失败：{err}"));
            return;
        }
        self.bot_schedules_cache
            .insert(bot_id.to_owned(), schedules);
        self.schedule_runs
            .entry(schedule_run_key(bot_id, schedule_id))
            .or_default()
            .next_run_at = next;
        self.persist_schedule_runs();
    }

    pub(super) fn delete_schedule(&mut self, bot_id: &str, schedule_id: &str) {
        let Some(home) = self.schedule_home(bot_id) else {
            return;
        };
        let Some(mut schedules) = self.bot_schedules_cache.get(bot_id).cloned() else {
            return;
        };
        schedules.retain(|s| s.id != schedule_id);
        if let Err(err) = save_bot_schedules(&home, &schedules) {
            self.runtime_notices.push(format!("删除计划失败：{err}"));
            return;
        }
        self.bot_schedules_cache
            .insert(bot_id.to_owned(), schedules);
        self.schedule_runs
            .remove(&schedule_run_key(bot_id, schedule_id));
        self.persist_schedule_runs();
    }

    fn trigger_schedule(
        &mut self,
        bot_id: &str,
        schedule: &ScheduleRecord,
        now: u64,
        next: Option<u64>,
    ) {
        self.schedule_runs.insert(
            schedule_run_key(bot_id, &schedule.id),
            ScheduleRunState {
                last_run_at: Some(now),
                last_status: Some("triggered".into()),
                next_run_at: if schedule.enabled { next } else { None },
            },
        );
        let bot = self
            .bot_records
            .iter()
            .find(|bot| bot.id == bot_id)
            .map_or(bot_id, |bot| bot.name.as_str());
        // Keep the complete prompt in the host notice path; triggering does not
        // imply a provider has accepted or executed these instructions.
        self.runtime_notices.push(format!(
            "定时计划已触发：{bot} · {} [{} / {}]\n{}",
            schedule.title, bot_id, schedule.id, schedule.prompt
        ));
    }

    pub(super) fn run_schedule_now(&mut self, bot_id: &str, schedule_id: &str, now: u64) {
        if let Some(schedule) = self
            .bot_schedules_cache
            .get(bot_id)
            .and_then(|list| list.iter().find(|s| s.id == schedule_id))
            .cloned()
        {
            let next = next_run_after(&schedule.expr, now);
            self.trigger_schedule(bot_id, &schedule, now, next);
            self.persist_schedule_runs();
        }
    }

    pub(super) fn tick_due_schedules(&mut self, now: u64) {
        let due: Vec<_> = self
            .bot_schedules_cache
            .iter()
            .flat_map(|(id, schedules)| {
                collect_due_schedules(id, schedules, &self.schedule_runs, now)
                    .into_iter()
                    .map(|(schedule, next)| (id.clone(), schedule, next))
            })
            .collect();
        if due.is_empty() {
            return;
        }
        for (id, schedule, next) in due {
            self.trigger_schedule(&id, &schedule, now, Some(next));
        }
        self.persist_schedule_runs();
    }

    pub(super) fn maybe_tick_schedules(&mut self) -> bool {
        if self
            .last_schedule_tick_at
            .is_some_and(|last| last.elapsed() < Duration::from_secs(15))
        {
            return false;
        }
        self.last_schedule_tick_at = Some(Instant::now());
        // Include Bots discovered or added since startup without requiring Refresh.
        let missing: Vec<_> = self
            .bot_records
            .iter()
            .filter(|bot| !self.bot_schedules_cache.contains_key(&bot.id))
            .map(|bot| bot.id.clone())
            .collect();
        let added = !missing.is_empty();
        for id in missing {
            self.reload_bot_schedules(&id);
        }
        if added {
            self.persist_schedule_runs();
        }
        self.bot_schedules_cache
            .retain(|id, _| self.bot_records.iter().any(|bot| bot.id == *id));
        self.tick_due_schedules(now_secs());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winc_ade_runtime::MissedRunPolicy;

    struct Fixture {
        shell: WincAdeShell,
        root: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "ade-schedules-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let mut snapshot = RuntimeSnapshot::default();
            snapshot.ui.bots_root = Some(root.join("bots"));
            snapshot.ui.bots_auto_sync = false;
            let mut shell =
                WincAdeShell::with_runtime_snapshot(AppWake::Noop, RuntimeClient::new(), snapshot);
            shell.bot_records = vec![BotRecord {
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
            shell.schedule_state_path = Some(root.join("ade-state.json"));
            let home = shell.schedule_home("bot").unwrap();
            std::fs::create_dir_all(&home).unwrap();
            save_bot_schedules(
                &home,
                &[ScheduleRecord {
                    id: "daily".into(),
                    title: "Daily summary".into(),
                    prompt: "Keep the entire prompt\nincluding this second line".into(),
                    expr: "@every 30m".into(),
                    enabled: true,
                    missed_policy: MissedRunPolicy::Skip,
                }],
            )
            .unwrap();
            shell.reload_all_bot_schedules();
            Self { shell, root }
        }

        fn key(&self) -> String {
            schedule_run_key("bot", "daily")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn loads_schedule_and_initializes_without_startup_trigger() {
        let mut f = Fixture::new();
        assert_eq!(f.shell.bot_schedules_cache["bot"][0].id, "daily");
        let next = f.shell.schedule_runs[&f.key()].next_run_at.unwrap();
        assert!(next > now_secs());
        f.shell.tick_due_schedules(now_secs());
        assert_eq!(f.shell.schedule_runs[&f.key()].last_run_at, None);
        assert!(f.shell.runtime_notices.is_empty());
        f.shell.load_schedule_runs();
        assert_eq!(f.shell.schedule_runs[&f.key()].next_run_at, Some(next));
    }

    #[test]
    fn toggle_writes_definition_without_local_run_fields() {
        let mut f = Fixture::new();
        f.shell.run_schedule_now("bot", "daily", 100);
        f.shell.toggle_schedule_enabled("bot", "daily");
        let home = f.shell.schedule_home("bot").unwrap();
        assert!(!load_bot_schedules(&home)[0].enabled);
        assert_eq!(f.shell.schedule_runs[&f.key()].next_run_at, None);
        assert_eq!(f.shell.schedule_runs[&f.key()].last_run_at, Some(100));
        f.shell.tick_due_schedules(u64::MAX);
        assert_eq!(f.shell.schedule_runs[&f.key()].last_run_at, Some(100));
        f.shell.run_schedule_now("bot", "daily", 200);
        assert_eq!(f.shell.schedule_runs[&f.key()].last_run_at, Some(200));
        assert_eq!(f.shell.schedule_runs[&f.key()].next_run_at, None);
        let text = std::fs::read_to_string(home.join("schedules.json")).unwrap();
        for field in [
            "lastRunAt",
            "lastStatus",
            "nextRunAt",
            "last_run_at",
            "last_status",
            "next_run_at",
        ] {
            assert!(!text.contains(field));
        }
        f.shell.toggle_schedule_enabled("bot", "daily");
        assert!(load_bot_schedules(&home)[0].enabled);
        assert!(f.shell.schedule_runs[&f.key()].next_run_at.unwrap() > now_secs());
    }

    #[test]
    fn delete_removes_definition_and_persisted_run_key() {
        let mut f = Fixture::new();
        f.shell.delete_schedule("bot", "daily");
        assert!(load_bot_schedules(&f.shell.schedule_home("bot").unwrap()).is_empty());
        assert!(f.shell.bot_schedules_cache["bot"].is_empty());
        assert!(!f.shell.schedule_runs.contains_key(&f.key()));
        f.shell.load_schedule_runs();
        assert!(!f.shell.schedule_runs.contains_key(&f.key()));
    }

    #[test]
    fn due_tick_triggers_once_advances_and_keeps_prompt() {
        let mut f = Fixture::new();
        let key = f.key();
        f.shell.schedule_runs.get_mut(&key).unwrap().next_run_at = Some(100);
        f.shell.tick_due_schedules(100);
        let run = &f.shell.schedule_runs[&key];
        assert_eq!(run.last_run_at, Some(100));
        assert_eq!(run.last_status.as_deref(), Some("triggered"));
        assert_eq!(run.next_run_at, next_run_after("@every 30m", 100));
        assert_eq!(f.shell.runtime_notices.len(), 1);
        assert!(f.shell.runtime_notices[0].contains(&f.shell.bot_schedules_cache["bot"][0].prompt));
        f.shell.tick_due_schedules(100);
        assert_eq!(f.shell.runtime_notices.len(), 1);
        f.shell.load_schedule_runs();
        assert_eq!(
            f.shell.schedule_runs[&key].last_status.as_deref(),
            Some("triggered")
        );
    }

    #[test]
    fn failed_definition_save_preserves_memory_and_run_state() {
        let mut f = Fixture::new();
        let before = f.shell.schedule_runs.clone();
        let path = f.shell.schedule_home("bot").unwrap().join("schedules.json");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        f.shell.toggle_schedule_enabled("bot", "daily");
        f.shell.delete_schedule("bot", "daily");
        assert!(f.shell.bot_schedules_cache["bot"][0].enabled);
        assert_eq!(f.shell.schedule_runs, before);
        assert_eq!(f.shell.runtime_notices.len(), 2);
    }

    #[test]
    fn exit_merge_preserves_other_state_and_checkpoint_wins_after_runtime_save() {
        let mut f = Fixture::new();
        let path = f.shell.schedule_state_path.clone().unwrap();
        let mut state = PersistedState::default();
        state.ui.bots_root = Some(f.root.join("unrelated"));
        save_state(&path, &state).unwrap();
        f.shell.run_schedule_now("bot", "daily", 100);
        f.shell.merge_schedule_runs_on_exit();
        let merged = load_state(&path).unwrap();
        assert_eq!(merged.ui, state.ui);
        assert_eq!(merged.schedule_runs, f.shell.schedule_runs);
        save_state(&path, &state).unwrap();
        f.shell.schedule_runs.clear();
        f.shell.load_schedule_runs();
        assert_eq!(f.shell.schedule_runs, merged.schedule_runs);
        save_state(&path, &merged).unwrap();
        std::fs::remove_file(f.shell.checkpoint_path().unwrap()).unwrap();
        f.shell.schedule_runs.clear();
        f.shell.load_schedule_runs();
        assert_eq!(f.shell.schedule_runs, merged.schedule_runs);
    }
}
