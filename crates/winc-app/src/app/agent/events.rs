//! Agent event dispatch and session-specific event handlers.

mod connection;
mod session;

use super::*;

impl Panel {
    pub(super) fn ingest_event(&mut self, event: Event, smooth: bool) {
        match event {
            Event::Ready { login_required } => {
                self.connecting_since = None;
                self.history_probe_failed = false;
                self.connection = if login_required {
                    Connection::Login
                } else {
                    Connection::Ready
                };
                if login_required {
                    if let Some(retry) = self.pending_retry.take() {
                        self.restore_retry_draft(retry.message);
                    }
                    self.error = None;
                    self.opening = None;
                    self.pending_new_session = false;
                    self.send_when_opened = false;
                    self.deferred_discover = false;
                    self.preload_requests.clear();
                    self.auto_resume_request = None;
                    self.catalog_reset_pending();
                } else {
                    let send_queued = std::mem::take(&mut self.send_when_opened);
                    if !self.in_follow_up() {
                        if self.pending_new_session {
                            self.pending_new_session = false;
                            self.new_conversation(send_queued);
                        } else if !self.dispatch_queue.is_empty() && self.opening.is_none() {
                            self.start_next_dispatch();
                        } else if let Some(selected) = self.selected.clone() {
                            self.choose(selected);
                            self.auto_resume_request = self
                                .opening
                                .filter(|opening| !opening.is_new)
                                .map(|opening| opening.request);
                        } else if self.auto_create_session {
                            self.new_conversation(send_queued);
                        }
                    }
                    // 优先让 NewSession / Resume 独占通道；模型列表仍立即拉取以保持选择可用，
                    // 较重的 History / Skills / RateLimits 延后到 SessionOpened 后再异步刷新。
                    if self.opening.is_some() {
                        self.deferred_discover = true;
                        self.discover_models();
                    } else {
                        self.deferred_discover = false;
                        self.discover();
                        if self.backend == Backend::Codex {
                            self.rate_limits_request = self.submit(Command::RateLimits);
                            self.rate_limits_refresh =
                                Some(Instant::now() + Duration::from_secs(60));
                        }
                    }
                }
            }
            Event::ImageInput(supported) => self.accepts_images = supported,
            Event::Capabilities(capabilities) => self.capabilities = capabilities,
            Event::SessionArchived(id) => self.session_archived(&id),
            Event::RateLimits(limits) => {
                self.rate_limits = limits;
                self.rate_limits_request = None;
            }
            Event::Disconnected(error) => {
                self.rate_limits.clear();
                self.account_tier = None;
                self.rate_limits_request = None;
                self.rate_limits_refresh = None;
                self.auto_resume_request = None;
                self.provider = None;
                self.provider_skip_permissions = None;
                self.connection = Connection::Unavailable;
                self.connecting_since = None;
                self.history_probe_failed = true;
                if let Some(retry) = self.pending_retry.take() {
                    self.restore_retry_draft(retry.message);
                }
                self.follow_up_opening = None;
                self.error = Some(failure(self.backend, error));
                self.opening = None;
                self.dispatch_opening = false;
                self.preload_requests.clear();
                self.approvals.clear();
                self.elicitations.clear();
                for session in self.conversations.values_mut() {
                    session.flush_stream();
                    if let Some(sent) = session.send_request.as_ref().filter(|sent| sent.queued) {
                        session.queue.push_front(QueuedMessage {
                            text: sent.text.clone(),
                            attachments: sent.attachments.clone(),
                            images: sent.images.clone(),
                        });
                    }
                    session.loaded = false;
                    session.older_request = None;
                    session.compact_request = None;
                    session.fail_auto_compaction();
                    if session.running.take().is_some() || session.send_request.take().is_some() {
                        session.status = Some(TurnStatus::Failed);
                    }
                    session.finish_timing();
                    session.send_request = None;
                    session.stop_request = None;
                    session.stop_requested_at = None;
                    session.stop_failed = false;
                    session.last_activity = None;
                    session.turn_has_output = false;
                    session.last_submission = None;
                }
            }
            event @ Event::RequestFailed(..) => self.handle_request_failed(event),
            event @ Event::SessionOpened(..) => self.handle_session_opened(event),
            Event::SessionHistoryTrimmed {
                session,
                kept_turns,
                trimmed_turns,
            } => {
                if let Some(conv) = self.conversations.get_mut(&session) {
                    conv.history_trimmed =
                        (trimmed_turns > 0).then_some((kept_turns, trimmed_turns));
                }
            }
            Event::Older(id, session, history, next) => {
                if let Some(session) = self.conversations.get_mut(&session)
                    && session.older_request == Some(id)
                {
                    session.older_request = None;
                    let has_room = session.transcript.prepend(history);
                    session.older_cursor = next
                        .filter(|cursor| has_room && Some(cursor) != session.older_cursor.as_ref());
                }
            }
            Event::TurnStarted(request, turn) => {
                if let Some(request) = request {
                    self.acknowledge_submission(&turn.session, request, false);
                }
                if let Some(session) = self.conversations.get_mut(&turn.session) {
                    if session.finished.as_ref() == Some(&turn) {
                        return;
                    }
                    if let Some(pending) = &mut session.auto_compaction
                        && pending.turn.is_none()
                        && match request {
                            Some(request) => session.compact_request == Some(request),
                            None => self.capabilities.compact,
                        }
                    {
                        pending.turn = Some(turn.clone());
                    }
                    if session.change_turn.as_ref() != Some(&turn) {
                        session.change_turn = Some(turn.clone());
                        session.changes.clear();
                    }
                    if session.running.as_ref() != Some(&turn) {
                        session.turn_has_output = false;
                    }
                    if session.running.as_ref() != Some(&turn)
                        || !matches!(session.timing, Some(TurnTiming::Running(_)))
                    {
                        session.timing = Some(TurnTiming::Running(Instant::now()));
                    }
                    session.last_activity = Some(Instant::now());
                    session.stop_requested_at = None;
                    session.stop_failed = false;
                    session.running = Some(turn);
                    session.status = Some(TurnStatus::Running);
                }
            }
            Event::TurnEnded(turn, status) => {
                if let Some(session) = self.conversations.get_mut(&turn.session)
                    && session
                        .running
                        .as_ref()
                        .is_none_or(|running| running == &turn)
                {
                    if session.running.as_ref() == Some(&turn) {
                        session.finish_timing();
                    }
                    let elapsed = match session.timing {
                        Some(TurnTiming::Finished(elapsed)) => Some(elapsed),
                        _ => None,
                    };
                    session.running = None;
                    let terminal = match status {
                        TurnStatus::Completed => "completed",
                        TurnStatus::Failed => "failed",
                        TurnStatus::Interrupted => "interrupted",
                        TurnStatus::Running => "",
                    };
                    let mut process_changed = false;
                    for card in session
                        .transcript
                        .cards
                        .iter_mut()
                        .rev()
                        .take_while(|card| card.turn == turn)
                    {
                        if !card.turn_finished {
                            card.process_expanded = None;
                            card.turn_finished = true;
                            card.turn_elapsed = elapsed;
                            process_changed = true;
                        }
                        if !card.done {
                            card.done = true;
                            card.item.status = terminal.into();
                        }
                    }
                    if process_changed {
                        session.transcript.mark_processes_dirty();
                    }
                    session.stop_request = None;
                    session.stop_requested_at = None;
                    session.stop_failed = false;
                    session.last_activity = None;
                    session.turn_has_output = false;
                    if status == TurnStatus::Completed {
                        session.completed_at = Some(Instant::now());
                        session.last_submission = None;
                    }
                    session.status = Some(status);
                    session.finished = Some(turn.clone());
                    session.transcript.flush_stream_matching(
                        |entry| entry.turn == turn && entry.kind == DeltaKind::Commentary,
                        session.finished.as_ref(),
                    );
                }
                self.finish_auto_compaction(&turn, status);
            }
            Event::Item(turn, mut item, done) => {
                if item.kind == ItemKind::User
                    && !self
                        .conversations
                        .get(&turn.session)
                        .is_some_and(|session| {
                            session
                                .auto_compaction
                                .as_ref()
                                .is_some_and(|pending| pending.turn.as_ref() == Some(&turn))
                        })
                {
                    self.seed_title(&turn.session, &item.text);
                }
                if item.kind == ItemKind::Compaction
                    && done
                    && let Some(session) = self.conversations.get_mut(&turn.session)
                    && session.auto_compaction.is_none()
                {
                    session.compact_request = None;
                }
                let files = self
                    .root
                    .as_deref()
                    .filter(|_| {
                        done && item.kind == ItemKind::FileChange && item.status == "completed"
                    })
                    .map(|root| editor::reported_changes(root, &item))
                    .unwrap_or_default();
                let smooth_session =
                    smooth && self.selected.as_deref() == Some(turn.session.as_str());
                if let Some(session) = self.conversations.get_mut(&turn.session) {
                    session.last_activity = Some(Instant::now());
                    if item.kind != ItemKind::User {
                        session.turn_has_output = true;
                    }
                    let buffered = session.transcript.reconcile_buffered_item(&turn, &mut item);
                    let turn_finished = session.finished.as_ref() == Some(&turn);
                    let first_completion = session
                        .transcript
                        .indices
                        .get(&(turn.clone(), item.id.clone()))
                        .and_then(|ordinal| {
                            session
                                .transcript
                                .cards
                                .get(ordinal - session.transcript.first)
                        })
                        .is_none_or(|card| !card.done);
                    if first_completion
                        && session
                            .change_turn
                            .as_ref()
                            .is_none_or(|active| active == &turn)
                    {
                        for (file, stat) in files {
                            session.note_change(&turn, file, true, stat);
                        }
                    }
                    session
                        .transcript
                        .update(turn, item.id.clone(), item.kind, |card| {
                            let mut item = item;
                            let was_done = card.done;
                            let kind_changed = card.item.kind != item.kind;
                            let output_changed =
                                !item.output.is_empty() && card.item.output != item.output;
                            if item.output.is_empty() {
                                item.output = std::mem::take(&mut card.item.output);
                            }
                            let text_changed = !item.text.is_empty() && card.item.text != item.text;
                            if item.text.is_empty() {
                                item.text = std::mem::take(&mut card.item.text);
                            }
                            if item.files.is_empty() {
                                item.files = std::mem::take(&mut card.item.files);
                            }
                            let cwd_changed = item.cwd.is_some() && card.item.cwd != item.cwd;
                            if item.cwd.is_none() {
                                item.cwd = card.item.cwd.take();
                            }
                            let exit_changed =
                                item.exit_code.is_some() && card.item.exit_code != item.exit_code;
                            if item.exit_code.is_none() {
                                item.exit_code = card.item.exit_code;
                            }
                            let duration_changed = item.duration_ms.is_some()
                                && card.item.duration_ms != item.duration_ms;
                            if item.duration_ms.is_none() {
                                item.duration_ms = card.item.duration_ms;
                            }
                            let meta_changed = card.item.status != item.status
                                || cwd_changed
                                || exit_changed
                                || duration_changed;
                            card.item = item;
                            card.done |= done;
                            card.turn_finished |= turn_finished;
                            if card.is_command_card() {
                                if !was_done {
                                    card.started_at.get_or_insert_with(Instant::now);
                                }
                                if !was_done
                                    && card.done
                                    && card.item.duration_ms.is_none()
                                    && card.elapsed_ms.is_none()
                                {
                                    card.elapsed_ms = card
                                        .started_at
                                        .map(|start| start.elapsed().as_millis() as u64);
                                }
                            }
                            card.dirty |= kind_changed
                                || text_changed
                                || meta_changed
                                || (was_done != card.done && card.is_command_card())
                                || (card.expanded && output_changed);
                        });
                    if smooth_session && !buffered {
                        session.transcript.arm_smooth_follow();
                    }
                }
            }
            Event::Delta(turn, id, kind, text) => {
                let smooth_session =
                    smooth && self.selected.as_deref() == Some(turn.session.as_str());
                if let Some(session) = self.conversations.get_mut(&turn.session) {
                    session.last_activity = Some(Instant::now());
                    session.turn_has_output = true;
                    let bufferable = matches!(
                        kind,
                        DeltaKind::Message | DeltaKind::Commentary | DeltaKind::Plan
                    );
                    if smooth_session && bufferable && session.transcript.anchor.is_none() {
                        session.transcript.enqueue_delta(turn, id, kind, text);
                        session.transcript.arm_smooth_follow();
                    } else {
                        let is_finished = session.finished.as_ref() == Some(&turn);
                        session
                            .transcript
                            .apply_delta(turn, id, kind, &text, is_finished);
                        if smooth_session {
                            session.transcript.arm_smooth_follow();
                        }
                    }
                }
            }
            Event::Files(turn, id, files, patch) => {
                if let Some(session) = self.conversations.get_mut(&turn.session) {
                    session.last_activity = Some(Instant::now());
                    session.turn_has_output = true;
                    session
                        .transcript
                        .update(turn, id, ItemKind::FileChange, |card| {
                            card.item.files = files;
                            card.item.output = patch;
                            card.dirty |= card.expanded;
                        });
                }
            }
            Event::Approval(approval) => {
                if let Some(session) = self.conversations.get_mut(&approval.turn.session) {
                    session.last_activity = Some(Instant::now());
                    session.turn_has_output = true;
                }
                if let Some(known) = self
                    .approvals
                    .iter_mut()
                    .find(|known| known.id == approval.id)
                {
                    *known = approval;
                    return;
                }
                if self.selected.as_ref() == Some(&approval.turn.session) {
                    self.show_tab(Tab::Chat);
                }
                if self.approvals.is_empty() {
                    self.scroll = 0.0;
                }
                self.approvals.push(approval);
            }
            Event::ApprovalResolved(id) => {
                if let Some(session_id) = self
                    .approvals
                    .iter()
                    .find(|approval| approval.id == id)
                    .map(|approval| approval.turn.session.clone())
                    && let Some(session) = self.conversations.get_mut(&session_id)
                {
                    session.last_activity = Some(Instant::now());
                }
                self.approvals.retain(|approval| approval.id != id);
            }
            Event::ApprovalExpired(id) => {
                if let Some(session_id) = self
                    .approvals
                    .iter()
                    .find(|approval| approval.id == id)
                    .map(|approval| approval.turn.session.clone())
                    && let Some(session) = self.conversations.get_mut(&session_id)
                {
                    session.last_activity = Some(Instant::now());
                }
                if self.approval().is_some_and(|approval| approval.id == id) {
                    self.error = Some(t!("agent-approval-expired").into());
                }
                self.approvals.retain(|approval| approval.id != id);
            }
            Event::SessionTitle(id, title) => self.title_received(&id, title),
            Event::Steered(id, session) => self.acknowledge_submission(&session, id, true),
            Event::Tokens(turn, total, last, window) => {
                if let Some(session) = self.conversations.get_mut(&turn.session) {
                    session.last_activity = Some(Instant::now());
                    session.tokens = (total, last, window);
                }
            }
            Event::History(id, sessions, next) => self.history_received(id, sessions, next),
            Event::Models(id, models, next) => self.models_received(id, models, next),
            Event::Skills(id, skills) => self.skills_received(id, skills),
            Event::AccountTier(tier) => self.account_tier = tier,
            Event::SessionCost(session, amount, currency) => {
                if let Some(conv) = self.conversations.get_mut(&session) {
                    conv.cost = Some((amount, currency));
                }
            }
            Event::SessionModes(session, modes, current) => {
                let mut apply_mode = None;
                let mut trigger_deferred_send = false;
                let mut should_record = false;
                let is_selected = self.selected.as_deref() == Some(session.as_str());
                if let Some(conv) = self.conversations.get_mut(&session) {
                    conv.modes = modes;
                    conv.mode = current;
                    if self.plan_only {
                        if conv.pending_restore.mode_request.is_none()
                            && !actions::conversation_in_plan(conv)
                        {
                            apply_mode = conv
                                .modes
                                .iter()
                                .find(|mode| actions::is_plan_mode_option(mode))
                                .map(|mode| mode.id.clone());
                        }
                    } else if let Some(target) = conv.pending_restore.mode.take() {
                        if conv.modes.iter().any(|mode| mode.id == target) {
                            if conv.mode.as_deref() != Some(target.as_str()) {
                                conv.mode = Some(target.clone());
                                conv.pending_restore.awaiting_mode = Some(target.clone());
                                apply_mode = Some(target);
                            }
                        } else if conv.modes.is_empty() {
                            conv.pending_restore.mode = Some(target);
                        }
                    }
                    if apply_mode.is_none()
                        && let Some(expected) = conv.pending_restore.awaiting_mode.clone()
                    {
                        if conv.mode.as_deref() == Some(expected.as_str()) {
                            conv.pending_restore.awaiting_mode = None;
                            conv.pending_restore.mode_request = None;
                        } else {
                            conv.mode = Some(expected);
                        }
                    }
                    should_record = !self.plan_only
                        && apply_mode.is_none()
                        && conv.pending_restore.mode.is_none()
                        && conv.pending_restore.awaiting_mode.is_none();
                    if is_selected
                        && conv.pending_restore.send_after_restore
                        && !conv.pending_restore.has_pending_work()
                    {
                        conv.pending_restore.send_after_restore = false;
                        trigger_deferred_send = true;
                    }
                }
                if should_record {
                    self.record_conversation_session_preferences(&session);
                }
                if let Some(mode) = apply_mode {
                    if let Some(req_id) = self.submit(Command::SetMode {
                        session: session.clone(),
                        mode,
                    }) {
                        if let Some(conv) = self.conversations.get_mut(&session) {
                            conv.pending_restore.mode_request = Some(req_id);
                        }
                    } else if let Some(conv) = self.conversations.get_mut(&session) {
                        conv.pending_restore.awaiting_mode = None;
                    }
                }
                if trigger_deferred_send {
                    self.send();
                } else {
                    self.maybe_complete_pending_retry();
                }
            }
            Event::SessionCommands(session, commands) => {
                if let Some(conv) = self.conversations.get_mut(&session) {
                    conv.commands = commands;
                }
            }
            event @ Event::SessionModels { .. } => self.handle_session_models(event),
            Event::Elicitation(elicit) => {
                if let Some(session) = self.conversations.get_mut(&elicit.session) {
                    session.last_activity = Some(Instant::now());
                    session.turn_has_output = true;
                }
                if self.follow_up.as_ref() == Some(&elicit.session) {
                    self.submit(Command::AnswerElicitation {
                        elicitation: elicit.id,
                        response: winc_agent::ElicitationResponse::Decline,
                    });
                    return;
                }
                if let Some(known) = self
                    .elicitations
                    .iter_mut()
                    .find(|known| known.request.id == elicit.id)
                {
                    *known = ElicitationDraft::new(elicit);
                    return;
                }
                if self.selected.as_ref() == Some(&elicit.session) {
                    self.show_tab(Tab::Chat);
                }
                if self.elicitations.is_empty() {
                    self.scroll = 0.0;
                }
                self.elicitations.push(ElicitationDraft::new(elicit));
            }
            Event::ElicitationResolved(id) => {
                if let Some(session_id) = self
                    .elicitations
                    .iter()
                    .find(|draft| draft.request.id == id)
                    .map(|draft| draft.request.session.clone())
                    && let Some(session) = self.conversations.get_mut(&session_id)
                {
                    session.last_activity = Some(Instant::now());
                }
                self.elicitations.retain(|draft| draft.request.id != id);
            }
            Event::ElicitationExpired(id) => {
                if let Some(session_id) = self
                    .elicitations
                    .iter()
                    .find(|draft| draft.request.id == id)
                    .map(|draft| draft.request.session.clone())
                    && let Some(session) = self.conversations.get_mut(&session_id)
                {
                    session.last_activity = Some(Instant::now());
                }
                if self
                    .elicitation()
                    .is_some_and(|draft| draft.request.id == id)
                {
                    self.error = Some(t!("agent-question-expired").into());
                }
                self.elicitations.retain(|draft| draft.request.id != id);
            }
            Event::Acknowledged(id) => {
                for session in self.conversations.values_mut() {
                    if session.pending_restore.mode_request == Some(id) {
                        session.pending_restore.mode_request = None;
                    }
                    if session.pending_restore.model_request == Some(id) {
                        session.pending_restore.model_request = None;
                    }
                    if session.compact_request == Some(id) && session.auto_compaction.is_none() {
                        session.compact_request = None;
                    }
                    if session.pending_restore.effort_request == Some(id) {
                        session.pending_restore.effort_request = None;
                    }
                }
            }
        }
    }
}
