//! Bot 右栏、定时任务、任务单、交付、Home 文件与派工卡片的点击处理。

use crate::*;

impl WincAdeShell {
    pub(super) fn handle_bot_panel_hit(&mut self, target: HitTarget, ctx: &mut HostContext<'_>) {
        match target {
            HitTarget::ToggleBotPanel => {
                if self.right_mode == RightPaneMode::BotPanel && self.diff_open {
                    self.right_mode = RightPaneMode::Tools;
                    if self.active_bot_id.is_some() {
                        self.bot_right_tab = Some(ShellToolsView::Files);
                    }
                } else {
                    self.diff_open = true;
                    self.right_mode = RightPaneMode::BotPanel;
                    self.bot_right_tab = None;
                    self.bot_panel_tab = BotPanelTab::Overview;
                    self.bot_panel_scroll = 0.0;
                    self.ensure_active_bot_id();
                    if self.bot_panel_tab == BotPanelTab::Files && self.bot_file_preview.is_none() {
                        self.refresh_bot_home_files_cache();
                    }
                }
                self.sync_layout_rects();
                self.save_ui_prefs();
                ctx.actions.request_redraw = true;
            }
            HitTarget::SelectToolsView(view) => self.on_tools_tab_clicked(ctx, view),
            HitTarget::OpenBotPanel(bot_id) => {
                self.bot_menu = None;
                self.set_active_bot_id(Some(bot_id));
                self.diff_open = true;
                self.right_mode = RightPaneMode::BotPanel;
                self.bot_right_tab = None;
                self.bot_panel_tab = BotPanelTab::Overview;
                self.bot_panel_scroll = 0.0;
                if self.bot_panel_tab == BotPanelTab::Files {
                    self.refresh_bot_home_files_cache();
                }
                self.sync_layout_rects();
                self.save_ui_prefs();
                ctx.actions.request_redraw = true;
            }
            HitTarget::ToggleScheduleEnabled {
                bot_id,
                schedule_id,
            } => {
                self.send_cmd(
                    RuntimeCommand::ToggleScheduleEnabled {
                        bot_id,
                        schedule_id,
                    },
                    ctx,
                );
                ctx.actions.request_redraw = true;
            }
            HitTarget::RunScheduleNow {
                bot_id,
                schedule_id,
            } => {
                self.send_cmd(
                    RuntimeCommand::RunScheduleNow {
                        bot_id,
                        schedule_id,
                    },
                    ctx,
                );
                ctx.actions.request_redraw = true;
            }
            HitTarget::DeleteSchedule {
                bot_id,
                schedule_id,
            } => {
                self.send_cmd(
                    RuntimeCommand::DeleteSchedule {
                        bot_id,
                        schedule_id,
                    },
                    ctx,
                );
                ctx.actions.request_redraw = true;
            }
            HitTarget::RefreshSchedules => {
                self.send_cmd(RuntimeCommand::ReloadSchedules, ctx);
                ctx.actions.request_redraw = true;
            }
            HitTarget::DeliverySetting(n) => {
                if self.delivery_rx.is_none()
                    && n < 5
                    && let Some(path) = self.ledger_path.clone()
                {
                    let mut next = self.ledger.clone();
                    next.settings.0[n] = !next.settings.0[n];
                    match next.save(&path) {
                        Ok(()) => {
                            self.ledger = next;
                            self.auto_checked.clear();
                            self.schedule_delivery(ctx);
                        }
                        Err(e) => ctx.actions.notices.push(e),
                    }
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::ApprovePlan(id, expected_version) => {
                if let Some(i) = self.snapshot.items.iter().find(|i| {
                    i.id == id
                        && i.kind == BotItemKind::Plan
                        && i.status == BotItemStatus::Open
                        && i.version == expected_version
                }) {
                    self.send_cmd(
                        RuntimeCommand::CompleteBotItem {
                            id,
                            expected_version,
                            verdict: Some(winc_ade_runtime::BotItemVerdict::Pass),
                            note: format!("{}\n{}", t!("ade-delivery-confirm-note"), i.note),
                        },
                        ctx,
                    );
                }
            }
            HitTarget::AcceptDelivery(id, v) => {
                self.start_delivery(id, v, None, true, ctx);
            }
            HitTarget::Deliver(id, v, push) => {
                self.start_delivery(id, v, push, false, ctx);
            }
            HitTarget::DismissDelivery(id, v) => {
                if self.delivery_rx.is_some() {
                    ctx.actions.notices.push(t!("ade-delivery-busy").to_owned());
                    return;
                }
                let Some(path) = self.ledger_path.clone() else {
                    ctx.actions
                        .notices
                        .push(t!("ade-delivery-ledger-missing").to_owned());
                    return;
                };
                let Some(i) = self
                    .snapshot
                    .items
                    .iter()
                    .find(|i| i.id == id && i.version == v && i.kind == BotItemKind::Merge)
                else {
                    ctx.actions
                        .notices
                        .push(t!("ade-delivery-proposal-missing").to_owned());
                    return;
                };
                let reason = Ticket::read(i)
                    .and_then(|t| t.check_ancestor_readonly())
                    .map_or_else(
                        || t!("ade-delivery-close-reason-manual").to_owned(),
                        |branch| t!("ade-delivery-close-reason-merged", branch = branch),
                    );
                let mut next = self.ledger.clone();
                next.dismissed.insert(id.clone(), reason.clone());
                next.entries.remove(&id);
                next.accepted.remove(&id);
                match next.save(&path) {
                    Ok(()) => {
                        self.auto_checked.remove(&id);
                        self.ledger = next;
                        ctx.actions.notices.push(t!(
                            "ade-delivery-closed-notice",
                            id = id.as_str(),
                            reason = reason.as_str(),
                        ));
                    }
                    Err(e) => ctx
                        .actions
                        .notices
                        .push(t!("ade-delivery-close-failed", err = e.as_str())),
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::RestoreDelivery(id) => {
                if self.delivery_rx.is_some() {
                    ctx.actions.notices.push(t!("ade-delivery-busy").to_owned());
                    return;
                }
                let Some(path) = self.ledger_path.clone() else {
                    ctx.actions
                        .notices
                        .push(t!("ade-delivery-ledger-missing").to_owned());
                    return;
                };
                let mut next = self.ledger.clone();
                if next.dismissed.remove(&id).is_some() {
                    next.entries.remove(&id);
                    match next.save(&path) {
                        Ok(()) => {
                            self.auto_checked.remove(&id);
                            self.ledger = next;
                            ctx.actions
                                .notices
                                .push(t!("ade-delivery-restored-notice", id = id.as_str()));
                        }
                        Err(e) => ctx
                            .actions
                            .notices
                            .push(t!("ade-delivery-restore-failed", err = e.as_str())),
                    }
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::ShowBotItem(id) => {
                if self.view == MainView::Delivery
                    && let Some(i) = self.snapshot.items.iter().find(|i| i.id == id)
                {
                    self.handle_hit(HitTarget::OpenBotPanel(i.to_bot.clone()), ctx);
                }
                self.bot_panel_tab = BotPanelTab::Items;
                self.bot_panel_show_done = true;
                self.bot_panel_focus = Some(id);
                self.bot_panel_scroll = 0.0;
                self.bot_item_inline_action = None;
                ctx.actions.request_redraw = true;
            }
            HitTarget::ShowBotSchedule(id) => {
                self.bot_panel_tab = BotPanelTab::Schedules;
                self.bot_panel_focus = Some(id);
                self.bot_panel_scroll = 0.0;
                ctx.actions.request_redraw = true;
            }
            HitTarget::SelectBotPanelTab(tab) => {
                self.bot_panel_focus = None;
                if self.bot_panel_tab != tab {
                    self.bot_panel_tab = tab;
                    self.bot_panel_scroll = 0.0;
                    self.bot_item_inline_action = None;
                    if tab == BotPanelTab::Files && self.bot_file_preview.is_none() {
                        self.refresh_bot_home_files_cache();
                    }
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::CloseBotPanel => {
                self.right_mode = RightPaneMode::Tools;
                self.sync_layout_rects();
                self.save_ui_prefs();
                ctx.actions.request_redraw = true;
            }
            HitTarget::SelectBotPanelBot(bot_id) => {
                self.set_active_bot_id(Some(bot_id));
                if self.bot_panel_tab == BotPanelTab::Files {
                    self.refresh_bot_home_files_cache();
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::ToggleBotItemSectionDone => {
                self.bot_panel_show_done = !self.bot_panel_show_done;
                ctx.actions.request_redraw = true;
            }
            HitTarget::ToggleBotItemActionComplete(id) => {
                if matches!(
                    self.bot_item_inline_action.as_ref(),
                    Some(BotItemInlineAction::Complete(cur)) if cur == &id
                ) {
                    self.bot_item_inline_action = None;
                } else {
                    self.bot_item_inline_action = Some(BotItemInlineAction::Complete(id));
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::ToggleBotItemActionReassign(id) => {
                if matches!(
                    self.bot_item_inline_action.as_ref(),
                    Some(BotItemInlineAction::Reassign(cur)) if cur == &id
                ) {
                    self.bot_item_inline_action = None;
                } else {
                    self.bot_item_inline_action = Some(BotItemInlineAction::Reassign(id));
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::CompleteBotItem {
                id,
                verdict,
                expected_version,
            } => {
                self.bot_item_inline_action = None;
                self.send_cmd(
                    RuntimeCommand::CompleteBotItem {
                        id,
                        verdict,
                        note: "completed in bot panel".to_owned(),
                        expected_version,
                    },
                    ctx,
                );
                ctx.actions.request_redraw = true;
            }
            HitTarget::ReassignBotItem {
                id,
                to_bot,
                expected_version,
            } => {
                self.bot_item_inline_action = None;
                self.send_cmd(
                    RuntimeCommand::ReassignBotItem {
                        id,
                        to_bot,
                        note: Some("reassigned in bot panel".to_owned()),
                        expected_version,
                    },
                    ctx,
                );
                ctx.actions.request_redraw = true;
            }
            HitTarget::DeliveryDiff(id) => {
                if let Some(i) = self.snapshot.items.iter().find(|i| i.id == id)
                    && let Some(t) = Ticket::read(i)
                    && let Some(wt) = i.worktree.clone()
                    && self.snapshot.dispatches.iter().any(|d| {
                        d.repo == t.repo
                            && d.worktree == wt
                            && d.branch == t.source
                            && d.base_ref.as_ref() == Some(&t.target)
                    })
                    && !t.target.starts_with('-')
                {
                    if self.is_bot_home(&wt)
                        || !self.snapshot.projects.iter().any(|p| p.root == t.repo)
                    {
                        self.record_delivery_error(
                            &id,
                            t!("ade-delivery-unregistered-target").to_owned(),
                            ctx,
                        );
                        return;
                    }
                    if !wt.exists() {
                        self.record_delivery_error(
                            &id,
                            t!(
                                "ade-delivery-worktree-missing",
                                path = wt.display().to_string(),
                            ),
                            ctx,
                        );
                        return;
                    }
                    self.view = MainView::Session;
                    self.selected_project = Some(t.repo);
                    self.selected_worktree = Some(wt.clone());
                    self.selected_diff_file = None;
                    self.diff_scroll = 0.0;
                    self.exit_review_or_editor(ctx);
                    self.right_mode = RightPaneMode::Tools;
                    self.diff_open = true;
                    self.send_cmd(
                        RuntimeCommand::LoadDiffFiles {
                            root: wt,
                            base_ref: Some(format!("refs/heads/{}", t.target)),
                        },
                        ctx,
                    );
                    self.sync_layout_rects();
                }
            }
            HitTarget::JumpBotItemWorktree(wt) => {
                let repo = self
                    .snapshot
                    .worktrees
                    .iter()
                    .find_map(|(r, list)| list.iter().any(|w| w.path == wt).then(|| r.clone()))
                    .or_else(|| {
                        self.snapshot
                            .projects
                            .iter()
                            .find(|p| wt.starts_with(&p.root))
                            .map(|p| p.root.clone())
                    })
                    .unwrap_or_else(|| wt.clone());
                self.handle_hit(HitTarget::SelectWorktree(repo, wt), ctx);
            }
            HitTarget::HomeRefresh => self.refresh_bot_home_files_cache(),
            HitTarget::HomeCancel => {}
            HitTarget::HomeInput => self.focus = FocusTarget::HomeName,
            HitTarget::HomeEdit(action, path) => {
                let mut field = TextField::default();
                if action == HomeAction::Rename {
                    field.set_text(&path.file_name().unwrap_or_default().to_string_lossy());
                }
                self.home_tree.edit = Some((action, path, field));
                self.bot_panel_scroll = 0.;
                self.focus = FocusTarget::HomeName;
            }
            HitTarget::HomeApply => match self.home_tree.apply() {
                Ok(()) => {
                    self.focus = FocusTarget::None;
                    self.refresh_bot_home_files_cache();
                }
                Err(err) => ctx
                    .actions
                    .notices
                    .push(t!("ade-bot-file-op-failed", err = err.to_string())),
            },
            HitTarget::HomeEditor(path) => {
                if self.home_tree.editable(&path) {
                    self.bot_file_preview = None;
                    ctx.actions.open_file = Some((path, ShellFileOpenSource::Tools));
                }
            }
            HitTarget::OpenBotFile(path) => {
                let Some(entry) = self.bot_home_files_cache.iter().find(|e| e.path == path) else {
                    return;
                };
                let previous = self.home_tree.pending.take();
                if entry.directory {
                    self.home_tree.toggle(path);
                    self.refresh_bot_home_files_cache();
                } else if previous.is_some_and(|(p, when)| {
                    p == path && when.elapsed() < Duration::from_millis(350)
                }) && !entry.managed
                {
                    self.handle_hit(HitTarget::HomeEditor(path), ctx);
                } else {
                    self.home_tree.pending = Some((path, Instant::now()));
                    let wake = self.wake.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(350));
                        wake.wake();
                    });
                }
            }
            HitTarget::CloseBotFilePreview => {
                self.bot_file_preview = None;
                self.bot_panel_scroll = 0.0;
                if self.bot_panel_tab == BotPanelTab::Files {
                    self.refresh_bot_home_files_cache();
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::CancelDispatch(dispatch_id) => {
                let can_cancel = self.snapshot.dispatches.iter().any(|d| {
                    d.id == dispatch_id
                        && matches!(d.status, DispatchStatus::Queued | DispatchStatus::Running)
                });
                if can_cancel {
                    self.send_cmd(
                        RuntimeCommand::UpdateDispatchStatus {
                            dispatch_id,
                            status: DispatchStatus::Failed,
                            summary: Some("cancelled in bot panel".to_owned()),
                            error_code: Some("cancelled".to_owned()),
                            retry_at: None,
                            provider_session_id: None,
                        },
                        ctx,
                    );
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::RetryDispatch(dispatch_id) => {
                let req = self
                    .snapshot
                    .dispatches
                    .iter()
                    .find(|d| d.id == dispatch_id && d.status == DispatchStatus::Failed)
                    .map(|d| DispatchRequest {
                        repo: d.repo.clone(),
                        branch: d.branch.clone(),
                        base_ref: d.base_ref.clone(),
                        worktree_path: Some(d.worktree.clone()),
                        backend: None,
                        brief: d.brief.clone(),
                        from_bot: d.from_bot.clone(),
                        model: d.model.clone(),
                        effort: d.effort.clone(),
                        permissions: d.permissions.clone(),
                        fallback_backends: Vec::new(),
                    });
                if let Some(req) = req {
                    self.send_cmd(RuntimeCommand::DispatchTask(req), ctx);
                }
                ctx.actions.request_redraw = true;
            }
            HitTarget::OpenBotFolder(bot_id) => {
                self.bot_menu = None;
                if let Some(rec) = self.bot_records.iter().find(|b| b.id == bot_id) {
                    let paths = ensure_bot_workspace(&self.active_bots_root(), rec);
                    open_dir_in_os(&paths.home_dir);
                }
            }
            _ => unreachable!("routed by shell::hit::handle_hit"),
        }
    }
}
