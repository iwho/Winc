//! 运行时事件泵、派工轮询、可见工作树与交付调度。

use crate::*;

impl WincAdeShell {
    pub(crate) fn flush_pending_dispatches(&mut self, ctx: &mut HostContext<'_>) {
        if ctx.actions.agent_action.is_some() {
            return;
        }
        let Some(rec) = self.pending_dispatches.pop_front() else {
            return;
        };
        if let Some(bot_id) = rec
            .from_bot
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            && let Some(source) = pick_preferred_session(
                ctx.agent_sessions
                    .iter()
                    .filter(|s| s.bot_id.as_deref() == Some(bot_id)),
            )
        {
            self.dispatch_source_tabs.insert(
                rec.worktree.clone(),
                DispatchSourceTab {
                    bot_id: bot_id.to_owned(),
                    worktree: source.worktree.clone(),
                    backend_key: source.backend_key.to_owned(),
                    session_id: source.id.clone(),
                },
            );
        }
        let dispatch_scope = (rec.worktree.clone(), None);
        let restore = if self.restored_scopes.contains(&dispatch_scope) {
            Vec::new()
        } else {
            self.restored_scopes.insert(dispatch_scope);
            self.saved_agent_tabs
                .iter()
                .filter(|t| t.worktree == rec.worktree && t.bot_id.is_none())
                .map(|t| ShellSavedTab {
                    bot_id: t.bot_id.clone(),
                    backend_key: t.backend.key().to_owned(),
                    session_id: t.session_id.clone(),
                    title: t.title.clone(),
                    active: t.active,
                    order: t.order,
                })
                .collect()
        };
        let label_prefix = rec
            .from_bot
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(t!("ade-dispatch-default-label"));
        let title = format!("[{label_prefix}] {}", rec.branch);
        self.active_host_dispatches.insert(
            rec.id.clone(),
            DispatchTrack {
                last_running: false,
                last_failed: false,
                reported_terminal: false,
                branch: rec.branch,
                from_bot: rec.from_bot,
            },
        );
        ctx.actions.agent_action = Some(ShellAgentAction::DispatchSession {
            dispatch_id: rec.id,
            title,
            restore,
            path: rec.worktree,
            backend_key: rec.backend.key().to_owned(),
            brief: rec.brief,
            model: rec.model,
            effort: rec.effort,
            permissions: rec.permissions,
        });
    }

    pub(crate) fn poll_host_dispatches(&mut self, live: &[ShellAgentSession]) {
        poll_host_dispatches_on(&mut self.runtime, &mut self.active_host_dispatches, live);
    }

    pub(crate) fn poll_temp_worktrees(
        &mut self,
        temp_worktrees: &BTreeMap<PathBuf, TempWorktreeMeta>,
        live: &[ShellAgentSession],
        now: u64,
        ctx: &mut HostContext<'_>,
    ) {
        if now.saturating_sub(self.temp_wt_last_check_at) < TEMP_WT_CHECK_INTERVAL_SECS {
            return;
        }
        self.temp_wt_last_check_at = now;
        if temp_worktrees.is_empty() {
            return;
        }
        let actions = evaluate_temp_worktree_actions(
            temp_worktrees,
            &self.snapshot.dispatches,
            &self.snapshot.sessions,
            live,
            &self.visible_worktrees,
            &self.temp_wt_last_interaction,
            &self.temp_wt_delete_attempted,
            self.selected_worktree.as_deref(),
            now,
        );
        for action in actions {
            match action {
                TempWorktreeAction::Hide { repo, worktree } => {
                    if let Some(list) = self.visible_worktrees.get_mut(&repo) {
                        let prev_len = list.len();
                        list.retain(|p| !draw::same_path(p, &worktree));
                        if list.len() != prev_len {
                            self.save_visible_worktrees(&repo);
                            ctx.actions.request_redraw = true;
                        }
                    }
                }
                TempWorktreeAction::Delete { repo, worktree } => {
                    self.temp_wt_delete_attempted.insert(worktree.clone(), now);
                    if let Some(list) = self.visible_worktrees.get_mut(&repo) {
                        let prev_len = list.len();
                        list.retain(|p| !draw::same_path(p, &worktree));
                        if list.len() != prev_len {
                            self.save_visible_worktrees(&repo);
                        }
                    }
                    self.send_cmd(
                        RuntimeCommand::RemoveWorktree {
                            repo,
                            path: worktree,
                            force: false,
                        },
                        ctx,
                    );
                }
            }
        }
    }


    pub(crate) fn save_visible_worktrees(&mut self, repo: &PathBuf) {
        let paths: Vec<PathBuf> = self
            .visible_worktrees
            .get(repo)
            .cloned()
            .unwrap_or_default();
        let _ = self.runtime.send(RuntimeCommand::SetVisibleWorktrees {
            repo: repo.clone(),
            paths,
        });
    }

    pub(crate) fn ensure_visible_worktree(&mut self, repo: &Path, path: &Path) {
        let list = self
            .visible_worktrees
            .entry(repo.to_path_buf())
            .or_default();
        if !list.iter().any(|p| draw::same_path(p, path)) {
            list.push(path.to_path_buf());
        }
    }

    pub(crate) fn pump_runtime(&mut self, ctx: &mut HostContext<'_>) -> (bool, Vec<String>) {
        if let Some(rx) = &self.delivery_rx {
            match rx.try_recv() {
                Ok((l, msg)) => {
                    for (id, progress) in &l.entries {
                        if !progress.error.is_empty()
                            && self
                                .ledger
                                .entries
                                .get(id)
                                .is_none_or(|old| old.error.is_empty())
                            && let Some(i) = self
                                .snapshot
                                .items
                                .iter()
                                .find(|i| i.id == *id && i.kind == BotItemKind::Merge)
                        {
                            if let Err(e) = self.runtime.send(RuntimeCommand::CreateBotItem(
                                winc_ade_runtime::BotItemRequest {
                                    from_bot: i.from_bot.clone(),
                                    to_bot: i.to_bot.clone(),
                                    kind: BotItemKind::Task,
                                    branch: i.branch.clone(),
                                    worktree: i.worktree.clone(),
                                    title: t!("ade-delivery-followup-title", id = id.as_str()),
                                    note: progress.error.clone(),
                                },
                            )) {
                                self.runtime_notices.push(t!(
                                    "ade-delivery-followup-failed",
                                    id = id.as_str(),
                                    err = e.to_string(),
                                ));
                            }
                        }
                    }
                    self.ledger = l;
                    ctx.actions.request_redraw = true;
                    self.runtime_notices.push(msg);
                    self.delivery_rx = None;
                    ctx.actions.request_redraw = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.delivery_rx = None;
                    self.runtime_notices
                        .push(t!("ade-delivery-interrupted").to_owned());
                }
                _ => {}
            }
        }
        let events = self.runtime.drain_events();

        let mut redraw = false;
        let mut notices = std::mem::take(&mut self.runtime_notices);
        let mut refreshed = BTreeSet::new();
        for event in events {
            match event {
                RuntimeEvent::WorktreesUpdated { repo, .. } => {
                    refreshed.insert(repo);
                    redraw = true;
                }
                RuntimeEvent::StateChanged
                | RuntimeEvent::DiffReportUpdated(_)
                | RuntimeEvent::FileDiffUpdated(_) => {
                    redraw = true;
                }
                RuntimeEvent::WorktreeChecked {
                    repo,
                    path,
                    summary,
                } => {
                    if let Some(pending) = self.pending_remove.as_mut()
                        && pending.repo == repo
                        && pending.path == path
                    {
                        pending.check = Some(summary);
                    }
                    redraw = true;
                }
                RuntimeEvent::SchedulesChanged => {
                    self.reload_all_bot_schedules();
                    redraw = true;
                }
                RuntimeEvent::ScheduleRunUpdated(run) => {
                    if run.schedule_id.starts_with("@memory-")
                        && self.bots_auto_sync
                        && self.bots_repo_url.is_some()
                    {
                        self.bot_sync_dirty = true;
                        let _ = self.bot_sync_timer.send(Duration::from_secs(5));
                    }
                    if let Some(notice) = schedules::run_notice(&run) {
                        notices.push(notice);
                    }
                    redraw = true;
                }
                RuntimeEvent::Pong => {}
                RuntimeEvent::TaskDispatched(rec) => {
                    let from = rec.from_bot.as_deref().unwrap_or("Bot");
                    self.ensure_visible_worktree(&rec.repo, &rec.worktree);
                    if !self
                        .expanded_worktrees
                        .iter()
                        .any(|p| draw::same_path(p, &rec.worktree))
                    {
                        self.expanded_worktrees.insert(rec.worktree.clone());
                    }
                    if !self.external_daemon && !self.active_host_dispatches.contains_key(&rec.id) {
                        self.pending_dispatches.push_back(rec.clone());
                    }
                    notices.push(t!(
                        "ade-dispatch-notice-sent",
                        from = from,
                        branch = rec.branch.as_str(),
                    ));
                    redraw = true;
                }
                RuntimeEvent::DispatchUpdated(rec) => {
                    if let Some(summary) = rec.summary {
                        notices.push(summary);
                    }
                    redraw = true;
                }
                RuntimeEvent::BotItemUpdated(_) | RuntimeEvent::BotUpdated(_) => {
                    redraw = true;
                }
                RuntimeEvent::Error(err) => {
                    notices.push(err.to_string());
                    redraw = true;
                }
            }
        }
        if redraw {
            let previous = std::mem::replace(&mut self.snapshot, self.runtime.snapshot());
            // 同步运行时已归一化后的项目与工作区顺序（例如附属工作树归并回主仓库后），
            // 以及运行时新增的可见工作树（如派工写入 state.visible_worktrees）。
            sync_visible_worktrees_from_snapshot(
                &mut self.visible_worktrees,
                &previous.visible_worktrees,
                &self.snapshot.visible_worktrees,
            );
            if self.snapshot.bots != previous.bots && self.snapshot.bots != self.bot_records {
                self.bot_records = self.snapshot.bots.clone();
                self.reload_all_bot_schedules();
                self.request_schedule_reload();
                self.rebuild_bot_entries();
                let max_seq = self
                    .bot_records
                    .iter()
                    .filter_map(|b| b.id.strip_prefix("bot-")?.parse::<u64>().ok())
                    .max()
                    .unwrap_or(0);
                self.next_bot_seq = self.next_bot_seq.max(max_seq.saturating_add(1));
                self.active_bot_id =
                    validate_active_bot_id(self.active_bot_id.as_deref(), &self.bot_records)
                        .map(str::to_owned);
            }
            // 仅对尚未有持久化显隐记录的仓库进行首次初始化（主工作树 + 已有会话的工作树）。
            // 若新快照中的工作树列表已变化（例如快照早于 WorktreesUpdated 到达或全量快照同步），
            // 也纳入本轮对账，避免下次收到事件时 previous 与 snapshot 相同而漏掉移除/重现恢复。
            for (repo, wts) in &self.snapshot.worktrees {
                if previous.worktrees.get(repo) != Some(wts) {
                    refreshed.insert(repo.clone());
                }
            }
            let mut changed = Vec::new();
            let mut fallback = None;
            for repo in &refreshed {
                let Some(wts) = self.snapshot.worktrees.get(repo) else {
                    continue;
                };
                let (did_change, removed, added) = reconcile_refreshed_worktrees(
                    &mut self.visible_worktrees,
                    repo,
                    previous.worktrees.get(repo).map(Vec::as_slice),
                    wts,
                    &self.snapshot.sessions,
                );
                if did_change {
                    changed.push(repo.clone());
                }
                apply_refreshed_worktree_expansion(
                    &mut self.expanded_worktrees,
                    &mut self.auto_expanded_running,
                    &self.nav_tree_prefs,
                    &removed,
                    &added,
                );
                for path in removed {
                    if self
                        .wt_client_picker
                        .as_ref()
                        .is_some_and(|(_, wt)| draw::same_path(wt, &path))
                    {
                        self.wt_client_picker = None;
                    }
                    if self
                        .pending_remove
                        .as_ref()
                        .is_some_and(|item| draw::same_path(&item.path, &path))
                    {
                        self.pending_remove = None;
                    }
                    if self
                        .selected_worktree
                        .as_ref()
                        .is_some_and(|sel| draw::same_path(sel, &path))
                        && !ctx
                            .agent_sessions
                            .iter()
                            .any(|s| s.active && s.bot_id.is_some())
                    {
                        fallback = Some(repo.clone());
                    }
                }
            }
            for repo in changed {
                self.save_visible_worktrees(&repo);
            }
            if let Some(repo) = fallback {
                self.selected_project = Some(repo.clone());
                self.selected_worktree = Some(repo.clone());
                self.selected_diff_file = None;
                self.diff_scroll = 0.0;
                self.save_ui_prefs();
                if self.view == MainView::Session {
                    ctx.actions.agent_action = Some(self.open_or_restore_worktree(repo.clone()));
                    self.send_cmd(
                        RuntimeCommand::LoadDiffFiles {
                            root: repo,
                            base_ref: None,
                        },
                        ctx,
                    );
                }
            }
            // 若选中项目被归一化归并，同步刷新选中项目指针。
            if let Some(sel) = &self.selected_project
                && !self.snapshot.projects.iter().any(|p| &p.root == sel)
            {
                self.selected_project = self
                    .snapshot
                    .ui
                    .selected_project
                    .clone()
                    .or_else(|| self.snapshot.projects.first().map(|p| p.root.clone()));
            }
            if self.selected_project.is_none() {
                self.selected_project = self.snapshot.projects.first().map(|p| p.root.clone());
                if self.selected_worktree.is_none() {
                    self.selected_worktree = self.selected_project.clone();
                }
            }
        }
        self.schedule_delivery(ctx);
        (redraw, notices)
    }

    pub(crate) fn schedule_delivery(&mut self, ctx: &mut HostContext<'_>) {
        if self.delivery_rx.is_some() || self.ledger_path.is_none() {
            return;
        }
        for i in &self.snapshot.items {
            if i.kind != BotItemKind::Merge
                || !i
                    .id
                    .strip_prefix("item-")
                    .is_some_and(|n| n.parse::<u64>().is_ok())
                || self.auto_checked.contains(&i.id)
                || self.ledger.dismissed.contains_key(&i.id)
            {
                continue;
            }
            let Some(t) = Ticket::read(i) else { continue };
            if !self.snapshot.projects.iter().any(|p| p.root == t.repo) {
                continue;
            }
            let Some(binding) = t.binding(i, &self.snapshot) else {
                continue;
            };
            let auto = self.ledger.settings.0[0]
                && t.proof.risk == "low"
                && !self.ledger.entries.contains_key(&i.id)
                && self
                    .snapshot
                    .bots
                    .iter()
                    .any(|b| b.id == i.from_bot && b.workspace_dir.as_ref() == Some(&t.repo));
            let observe = self.ledger.settings.0[3]
                && self.ledger.accepted.get(&i.id) == Some(&binding)
                && self
                    .ledger
                    .entries
                    .get(&i.id)
                    .is_none_or(|p| p.error.is_empty() && !p.pushed);
            if auto || observe {
                self.auto_checked.insert(i.id.clone());
                self.start_delivery(i.id.clone(), i.version, None, false, ctx);
                return;
            }
        }
    }

    pub(crate) fn record_delivery_error(&mut self, id: &str, err: String, ctx: &mut HostContext<'_>) {
        if let Some(path) = self.ledger_path.clone() {
            let mut next = self.ledger.clone();
            next.entries.entry(id.to_owned()).or_default().error = err.clone();
            if let Ok(()) = next.save(&path) {
                self.ledger = next;
            }
        }
        ctx.actions.notices.push(err);
        ctx.actions.request_redraw = true;
    }

    pub(crate) fn start_delivery(
        &mut self,
        id: String,
        v: u64,
        push: Option<bool>,
        accept: bool,
        ctx: &mut HostContext<'_>,
    ) {
        if self.delivery_rx.is_none()
            && let Some(path) = self.ledger_path.clone()
            && let Some(i) = self
                .snapshot
                .items
                .iter()
                .find(|i| i.id == id && i.version == v)
            && let Some(ticket) = Ticket::read(i)
            && self.snapshot.projects.iter().any(|p| p.root == ticket.repo)
        {
            if self.ledger.dismissed.contains_key(&id) {
                ctx.actions
                    .notices
                    .push(t!("ade-delivery-archived-need-restore").to_owned());
                return;
            }
            let Some(binding) = ticket.binding(i, &self.snapshot) else {
                self.record_delivery_error(
                    &id,
                    t!("ade-delivery-mismatch").to_owned(),
                    ctx,
                );
                return;
            };
            let expected_base = self
                .snapshot
                .worktrees
                .get(&ticket.repo)
                .and_then(|trees| trees.iter().find(|t| t.path == ticket.repo))
                .and_then(|t| t.oid.clone());
            let wt = i.worktree.clone().unwrap();
            let independent = i.from_bot != i.to_bot;
            if ![&i.from_bot, &i.to_bot]
                .iter()
                .all(|id| self.snapshot.bots.iter().any(|b| &b.id == *id))
            {
                self.record_delivery_error(
                    &id,
                    t!("ade-delivery-check-identities").to_owned(),
                    ctx,
                );
                return;
            }
            let reviewed_base = ticket.reviewed_base(i, &self.snapshot);
            let passive =
                !accept
                    && push.is_none()
                    && self.ledger.settings.0[0]
                    && ticket.proof.risk == "low"
                    && !self.ledger.entries.contains_key(&id)
                    && self.snapshot.bots.iter().any(|b| {
                        b.id == i.from_bot && b.workspace_dir.as_ref() == Some(&ticket.repo)
                    });
            if !accept && !passive && self.ledger.accepted.get(&id) != Some(&binding) {
                self.record_delivery_error(
                    &id,
                    t!("ade-delivery-need-acceptance").to_owned(),
                    ctx,
                );
                return;
            }
            if accept {
                self.auto_checked.remove(&id);
            }
            let (tx, rx) = mpsc::channel();
            self.delivery_rx = Some(rx);
            let mut ledger = self.ledger.clone();
            let wake = self.wake.clone();
            std::thread::spawn(move || {
                let settings = ledger.settings.clone();
                if accept {
                    let result = ticket.validate_source(&wt, independent).and_then(|()| {
                        let mut next = ledger.clone();
                        next.entries.remove(&id);
                        next.accepted.insert(id.clone(), binding);
                        next.save(&path)?;
                        ledger = next;
                        Ok(())
                    });
                    let msg = match result {
                        Ok(()) => t!("ade-delivery-acceptance-passed").to_owned(),
                        Err(err) => {
                            ledger.entries.entry(id.clone()).or_default().error = err.clone();
                            let _ = ledger.save(&path);
                            t!("ade-delivery-acceptance-failed", err = err.as_str())
                        }
                    };
                    let _ = tx.send((ledger, msg));
                    wake.wake();
                    return;
                }
                if passive {
                    ledger.entries.entry(id.clone()).or_default().error =
                        t!("ade-delivery-running-or-interrupted").to_owned();
                    let result = ledger.save(&path).and_then(|()| {
                        if independent && reviewed_base.is_none() {
                            return Err(t!("ade-delivery-review-credential-mismatch").to_owned());
                        }
                        ticket.deliver_passive(
                            &wt,
                            &mut ledger,
                            &path,
                            &id,
                            binding,
                            (expected_base.as_deref(), reviewed_base.as_ref()),
                        )
                    });
                    let error = result
                        .err()
                        .map(|e| t!("ade-delivery-manual-decision", err = e.as_str()))
                        .unwrap_or_default();
                    ledger.entries.entry(id).or_default().error = error.clone();
                    let msg = ledger.save(&path).err().unwrap_or_else(|| {
                        if error.is_empty() {
                            t!("ade-delivery-all-done").to_owned()
                        } else {
                            t!("ade-delivery-failed", err = error.as_str())
                        }
                    });
                    let _ = tx.send((ledger, msg));
                    wake.wake();
                    return;
                }
                if push.is_none() && settings.0[3] {
                    let mut observed = ledger.entries.get(&id).cloned().unwrap_or_default();
                    if ticket.reconcile(&mut observed).is_ok() && observed.merged {
                        if settings.0[2] && !observed.tested && observed.error.is_empty() {
                            observed.error = t!("ade-delivery-external-retest-needed").to_owned();
                        }
                        ledger.entries.insert(id.clone(), observed);
                        let msg = ledger
                            .save(&path)
                            .err()
                            .unwrap_or_else(|| t!("ade-delivery-merge-checked").to_owned());
                        let _ = tx.send((ledger, msg));
                        wake.wake();
                        return;
                    }
                }
                let Some(push) = push else {
                    let _ = tx.send((ledger, t!("ade-delivery-need-confirm").to_owned()));
                    wake.wake();
                    return;
                };
                let mut progress = ledger.entries.get(&id).cloned().unwrap_or_default();
                progress.error = t!("ade-delivery-running-or-interrupted").to_owned();
                let settings = ledger.settings.clone();
                let mut save = |p: &winc_ade_runtime::delivery::Progress| {
                    ledger.entries.insert(id.clone(), p.clone());
                    ledger.save(&path)
                };
                let res = save(&progress)
                    .and_then(|()| ticket.execute(&mut progress, push, &settings, &mut save));
                progress.error = res.err().unwrap_or_default();
                let msg = match save(&progress) {
                    Err(e) => e,
                    Ok(()) if progress.error.is_empty() => t!("ade-delivery-done").to_owned(),
                    _ => t!("ade-delivery-failed", err = progress.error.as_str()),
                };
                let _ = tx.send((ledger, msg));
                wake.wake();
            });
        } else {
            ctx.actions
                .notices
                .push(t!("ade-delivery-busy-or-unregistered").to_owned())
        }
        ctx.actions.request_redraw = true;
    }
}
