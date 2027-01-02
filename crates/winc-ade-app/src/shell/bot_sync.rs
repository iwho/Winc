//! Bot 远端/本地同步草稿校验、错误格式化、扫描与维护文案。

use crate::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BotSyncPhase {
    Idle,
    Succeeded,
    Failed,
}

pub(crate) fn format_sync_age(at: SystemTime, now: SystemTime) -> String {
    let secs = now.duration_since(at).map_or(0, |d| d.as_secs());
    if secs < 60 {
        t!("ade-common-just-now").to_owned()
    } else if secs < 3600 {
        t!("ade-common-minutes-ago", count = secs / 60)
    } else {
        t!("ade-common-hours-ago", count = secs / 3600)
    }
}

#[derive(Default)]
pub(crate) struct Panel {
    pub(crate) open: bool,
    pub(crate) index: usize,
    pub(crate) policy: winc_ade_runtime::maintenance::Policy,
    pub(crate) preview: Option<Vec<(String, Vec<winc_ade_runtime::maintenance::Candidate>)>>,
    pub(crate) note: String,
}
pub(crate) struct BotSyncModalDraft {
    pub(crate) panel: Panel,
    pub(crate) url: TextField,
    pub(crate) root: Option<PathBuf>,
    pub(crate) auto_sync: bool,
    pub(crate) error: Option<String>,
}

impl BotSyncModalDraft {
    pub(crate) fn validated_url(&self) -> Result<Option<String>, String> {
        if self.url.text().trim().is_empty() {
            return Ok(None);
        }
        normalize_repo_url(self.url.text())
            .map(Some)
            .ok_or_else(|| t!("ade-sync-err-invalid-url-detail").to_owned())
    }
}

pub(crate) fn format_bot_sync_error(err: &BotSyncError) -> String {
    match err {
        BotSyncError::InvalidUrl(_) => t!("ade-sync-err-invalid-url").to_owned(),
        BotSyncError::DirectoryNotEmptyNotRepo => t!("ade-sync-err-nonempty-dir").to_owned(),
        BotSyncError::RemoteMismatch { current, expected } => t!(
            "ade-sync-err-origin-mismatch",
            current = current.as_str(),
            expected = expected.as_str(),
        ),
        BotSyncError::SensitiveContent { path, reason } => t!(
            "ade-sync-err-sensitive",
            path = path.as_str(),
            reason = reason.as_str(),
        ),
        BotSyncError::Conflict(detail) => t!("ade-sync-err-conflict", detail = detail.as_str()),
        BotSyncError::GitFailed { op, detail } => {
            t!("ade-sync-err-git", op = *op, detail = detail.as_str())
        }
    }
}

pub(crate) struct BotModalDraft {
    pub(crate) editing_bot_id: Option<String>,
    pub(crate) name: TextField,
    pub(crate) avatar: Option<String>,
    pub(crate) color: Option<u8>,
    pub(crate) backend: Backend,
    pub(crate) prompt: TextField,
    pub(crate) workspace_dir: Option<PathBuf>,
    pub(crate) memory_enabled: bool,
}



impl WincAdeShell {
    pub(crate) fn accept_bots_folder(&mut self, path: Option<&Path>) -> bool {
        if !matches!(self.pending_folder, Some(FolderPurpose::BotsRoot)) {
            return false;
        }
        self.pending_folder = None;
        if let (Some(draft), Some(path)) = (self.bot_sync_modal.as_mut(), path) {
            draft.root = Some(path.to_owned());
        }
        true
    }

    pub(crate) fn save_bot_sync_modal(&mut self) {
        if self.bot_sync_in_flight {
            return;
        }
        let Some(draft) = self.bot_sync_modal.as_mut() else {
            return;
        };
        let url = match draft.validated_url() {
            Ok(url) => url,
            Err(error) => {
                draft.error = Some(error);
                return;
            }
        };
        let new_root = draft.root.clone();
        let new_auto = draft.auto_sync;
        self.maintenance = draft.panel.policy.clone();
        if self.bots_root != new_root || self.bots_repo_url != url {
            // A different repository or directory must not inherit the previous success time.
            self.bot_sync_phase = BotSyncPhase::Idle;
            self.bot_sync_last_success = None;
            self.bot_sync_status = None;
        }
        self.bots_root = new_root;
        self.bots_repo_url = url;
        self.bots_auto_sync = new_auto;
        self.save_ui_prefs();
        self.bot_sync_modal = None;
        self.pending_folder = None;
        self.focus = FocusTarget::None;
        self.ime_preedit = None;
        if self.bots_repo_url.is_some() {
            self.start_bot_sync();
        } else {
            self.scan_local_bots_root();
            self.bot_sync_status = Some(t!("ade-sync-status-local").to_owned());
        }
    }

    /// Rescan the local shared directory and record it as the latest successful scan.
    pub(crate) fn scan_local_bots_root(&mut self) {
        self.sync_bots_from_root(true);
        self.bot_sync_phase = BotSyncPhase::Succeeded;
        self.bot_sync_last_success = Some(SystemTime::now());
        self.bot_sync_status = Some(t!("ade-sync-status-scanned").to_owned());
    }

    pub(crate) fn maintenance_label(&self, bot: Option<&BotRecord>) -> String {
        self.snapshot
            .schedule_history
            .iter()
            .filter(|r| {
                bot.is_some_and(|b| b.id == r.bot_id) && r.schedule_id.starts_with("@memory-")
            })
            .max_by_key(|r| r.started_at)
            .map(|r| {
                t!(
                    "ade-maint-last-review",
                    when = winc_ade_runtime::maintenance::local_time(r.started_at),
                    summary = if r.error_code.as_deref() == Some("memory_prepare") {
                        r.summary
                            .as_deref()
                            .unwrap_or(t!("ade-maint-review-failed-fallback"))
                    } else {
                        r.status.as_key()
                    },
                )
            })
            .unwrap_or_else(|| t!("ade-maint-no-review").to_owned())
    }
    pub(crate) fn cleanup_label(&self, bot: Option<&BotRecord>) -> String {
        let Some(bot) = bot else { return String::new() };
        let paths = BotHomePaths::from_record(&self.active_bots_root(), bot);
        let result = winc_ade_runtime::maintenance::last_cleanup(&paths.home_dir);
        if result.is_empty() {
            t!("ade-maint-no-clean").to_owned()
        } else {
            t!("ade-maint-last-clean", result = result)
        }
    }

    pub(crate) fn bot_sync_view_text(&self) -> (String, String, String, &'static str) {
        let repo = self.bots_repo_url.is_some();
        let policy = match (repo, self.bots_auto_sync) {
            (false, _) => t!("ade-sync-policy-local"),
            (true, true) => t!("ade-sync-policy-auto-on"),
            (true, false) => t!("ade-sync-policy-auto-off"),
        };
        let phase = match (self.bot_sync_in_flight, self.bot_sync_phase, repo) {
            (true, _, _) => t!("ade-sync-phase-running"),
            (false, BotSyncPhase::Succeeded, true) => t!("ade-sync-phase-synced"),
            (false, BotSyncPhase::Succeeded, false) => t!("ade-sync-phase-scanned"),
            (false, BotSyncPhase::Failed, _) => t!("ade-sync-phase-failed"),
            (false, BotSyncPhase::Idle, true) => t!("ade-sync-phase-not-synced"),
            (false, BotSyncPhase::Idle, false) => t!("ade-sync-phase-not-scanned"),
        };
        let last = match self.bot_sync_last_success {
            Some(at) => format_sync_age(at, SystemTime::now()),
            None if repo => t!("ade-sync-phase-not-synced").to_owned(),
            None => t!("ade-sync-phase-not-scanned").to_owned(),
        };
        let label = if repo {
            t!("ade-sync-action-sync-now")
        } else {
            t!("ade-sync-action-scan-now")
        };
        (policy.to_owned(), phase.to_owned(), last, label)
    }

    pub(crate) fn start_bot_sync(&mut self) {
        if self.bot_sync_in_flight {
            return;
        }
        let Some(url) = self.bots_repo_url.clone() else {
            return;
        };
        let root = self.active_bots_root();
        let auto_push = self.bots_auto_sync;
        let tx = self.bot_sync_tx.clone();
        let wake = self.wake.clone();
        self.bot_sync_in_flight = true;
        self.bot_sync_dirty = false;
        self.bot_sync_last_started = Some(Instant::now());
        self.bot_sync_status = Some(t!("ade-sync-phase-running").to_owned());
        let spawned = std::thread::Builder::new()
            .name("bot-github-sync".into())
            .spawn(move || {
                let result =
                    std::panic::catch_unwind(|| sync_bots_repo(&root, &url, auto_push, None))
                        .unwrap_or_else(|_| {
                            Err(BotSyncError::GitFailed {
                                op: "sync",
                                detail: t!("ade-sync-thread-crashed").to_owned(),
                            })
                        });
                let _ = tx.send(BotSyncResult { root, url, result });
                wake.wake();
            });
        if let Err(error) = spawned {
            self.bot_sync_in_flight = false;
            self.bot_sync_phase = BotSyncPhase::Failed;
            let message = t!("ade-sync-spawn-failed", err = error.to_string());
            self.bot_sync_status = Some(message.clone());
            self.runtime_notices.push(message);
        }
    }

    pub(crate) fn maybe_auto_sync_bots(&mut self) {
        if !self.bots_auto_sync || !self.runtime_ready() || self.bot_sync_in_flight {
            return;
        }
        let interval = if self.bot_sync_dirty { 5 } else { 300 };
        if self
            .bot_sync_last_started
            .is_none_or(|last| last.elapsed() >= Duration::from_secs(interval))
        {
            self.start_bot_sync();
        }
    }

    pub(crate) fn drain_bot_sync(&mut self) -> bool {
        let mut changed = false;
        while let Ok(completed) = self.bot_sync_rx.try_recv() {
            changed = true;
            self.bot_sync_in_flight = false;
            if self.bot_sync_dirty {
                let _ = self.bot_sync_timer.send(Duration::from_secs(5));
            }
            let current = completed.root == self.active_bots_root()
                && self.bots_repo_url.as_deref() == Some(completed.url.as_str());
            if !current {
                // Results for a previous repository/directory must not look like the new one succeeded.
                let message = t!("ade-sync-status-ignored-stale").to_owned();
                self.bot_sync_status = Some(message.clone());
                self.runtime_notices.push(message);
                continue;
            }
            self.bot_sync_phase = if completed.result.is_ok() {
                self.bot_sync_last_success = Some(SystemTime::now());
                BotSyncPhase::Succeeded
            } else {
                BotSyncPhase::Failed
            };
            let message = match completed.result {
                Ok(outcome) => {
                    self.sync_bots_from_root(false);
                    let mut parts = Vec::new();
                    if outcome.cloned {
                        parts.push(t!("ade-sync-part-cloned"));
                    }
                    if outcome.pulled {
                        parts.push(t!("ade-sync-part-pulled"));
                    }
                    if outcome.committed {
                        parts.push(t!("ade-sync-part-committed"));
                    }
                    parts.push(if outcome.pushed {
                        t!("ade-sync-part-pushed")
                    } else {
                        t!("ade-sync-part-refreshed")
                    });
                    let sep = if winc_i18n::locale() == winc_i18n::Locale::EnUs {
                        "; "
                    } else {
                        "；"
                    };
                    t!("ade-sync-status-done", detail = parts.join(sep))
                }
                Err(error) => format_bot_sync_error(&error),
            };
            self.bot_sync_status = Some(message.clone());
            self.runtime_notices.push(message);
        }
        changed
    }


    pub(crate) fn rebuild_bot_entries(&mut self) {
        let prev_collapsed: BTreeMap<String, bool> = self
            .bots
            .iter()
            .map(|b| (b.id.clone(), b.collapsed))
            .collect();
        self.bots = self
            .bot_records
            .iter()
            .map(|rec| {
                let collapsed = prev_collapsed
                    .get(&rec.id)
                    .copied()
                    .or_else(|| self.nav_tree_prefs.bot_collapsed(&rec.id))
                    .unwrap_or(nav_tree_prefs::DEFAULT_BOT_COLLAPSED);
                bot_entry_from_record_with_collapsed(rec, collapsed)
            })
            .collect();
    }

    pub(crate) fn sync_bots_from_root(&mut self, notify: bool) {
        let root = self.active_bots_root();
        let (records, errors) = sync_bot_records_from_root(&root, &self.bot_records);
        if records != self.bot_records {
            self.bot_records = records;
            self.rebuild_bot_entries();
            self.next_bot_seq = self
                .bot_records
                .iter()
                .filter_map(|b| b.id.strip_prefix("bot-")?.parse::<u64>().ok())
                .max()
                .unwrap_or(0)
                + 1;
            if let Err(err) = self
                .runtime
                .send(RuntimeCommand::SaveBots(self.bot_records.clone()))
            {
                self.runtime_notices.push(err.to_string());
            }
        }
        self.request_schedule_reload();
        self.refresh_bot_home_files_cache();
        self.bot_file_preview = None;
        if notify {
            self.runtime_notices.push(t!(
                "ade-sync-scanned-notice",
                dir = root.display().to_string(),
                count = self.bot_records.len(),
            ));
        }
        self.runtime_notices.extend(errors);
    }

}
