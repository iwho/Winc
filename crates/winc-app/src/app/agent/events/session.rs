//! Session restoration and model-state event handling.

use super::*;

impl Panel {
    pub(super) fn handle_session_opened(&mut self, event: Event) {
        match event {
            Event::SessionOpened(id, mut session, history, older_cursor) => {
                if self.follow_up_opening == Some(id) {
                    self.finish_follow_up_session(session);
                    return;
                }
                let is_preload = self.preload_requests.remove(&id).is_some();
                let (send, is_new) = if is_preload {
                    (false, false)
                } else {
                    let Some(opening) = self.opening.filter(|opening| opening.request == id) else {
                        return;
                    };
                    self.opening = None;
                    if self.auto_resume_request == Some(id) {
                        self.auto_resume_request = None;
                    }
                    (opening.send, opening.is_new)
                };
                let key = session.id.clone();
                if session.title.trim().is_empty() {
                    session.title = self
                        .conversations
                        .get(&key)
                        .map(|known| known.session.title.as_str())
                        .filter(|title| !title.trim().is_empty())
                        .map(str::to_owned)
                        .or_else(|| {
                            self.catalog
                                .history
                                .iter()
                                .find(|entry| entry.id == key && !entry.title.trim().is_empty())
                                .map(|entry| entry.title.clone())
                        })
                        .or_else(|| {
                            history
                                .iter()
                                .flat_map(|turn| &turn.items)
                                .filter(|item| item.kind == ItemKind::User)
                                .find_map(|item| sessions::prompt_title(&item.text))
                        })
                        .unwrap_or_default();
                }
                self.remember_session(&session);
                let is_existing = self.conversations.contains_key(&key);
                let order = if is_existing {
                    0
                } else {
                    let assigned = self
                        .pending_session_order
                        .take()
                        .unwrap_or_else(panel::next_global_session_order);
                    self.next_session_order = self.next_session_order.max(assigned);
                    assigned
                };
                let conversation = self.conversations.entry(key.clone()).or_insert_with(|| {
                    let mut conv = Conversation::new(session.clone());
                    conv.order = order;
                    conv
                });
                conversation.loaded = true;
                conversation.older_cursor = older_cursor;
                conversation.history_trimmed = None;
                conversation.session = session;
                let dispatched = if is_new && self.dispatch_opening {
                    self.dispatch_opening = false;
                    self.dispatch_queue.pop_front()
                } else {
                    None
                };
                if let Some(dispatch) = dispatched.as_ref().filter(|d| {
                    self.backend == Backend::Antigravity
                        && (d.skip_permissions.is_none()
                            || self.provider_skip_permissions != d.skip_permissions)
                }) {
                    if !is_existing {
                        self.conversations.remove(&key);
                    }
                    let pending_order = self
                        .pending_session_order
                        .take()
                        .or((order > 0).then_some(order));
                    self.record_failed_dispatch(
                        self.backend,
                        dispatch.dispatch_id.clone(),
                        dispatch.title.clone(),
                        "rejected",
                        pending_order,
                    );
                    if self.connection == Connection::Ready && self.opening.is_none() {
                        self.start_next_dispatch();
                    }
                    return;
                }
                if is_new {
                    if let Some(dispatch) = &dispatched {
                        conversation.dispatch_id = Some(dispatch.dispatch_id.clone());
                        if !dispatch.title.trim().is_empty() {
                            conversation.session.title = dispatch.title.clone();
                        }
                        conversation.system_prompt_sent = true;
                    } else {
                        conversation.bot_id = self.pending_bot_id.take();
                        if self.pending_system_prompt.is_some() {
                            conversation.system_prompt = self.pending_system_prompt.take();
                            conversation.system_prompt_sent = false;
                        }
                    }
                    if self.capabilities.plan_mode {
                        conversation.plan_mode = self.default_plan_mode;
                    }
                } else {
                    conversation.system_prompt_sent = true;
                }
                let mut defer_send = false;
                let saved_session_prefs = if is_new {
                    None
                } else {
                    self.saved_session_preferences
                        .get(&format!("{}:{key}", self.backend.key()))
                        .cloned()
                };
                if is_new {
                    conversation.permissions = self.permissions;
                    conversation.skip_permissions = self.antigravity_skip_permissions;
                    if let Some(dispatch) = &dispatched {
                        if let Some(permissions) = dispatch.permissions {
                            conversation.permissions = permissions;
                        }
                        if let Some(skip_permissions) = dispatch.skip_permissions {
                            conversation.skip_permissions = skip_permissions;
                        }
                    }
                    let dispatch_model = dispatched.as_ref().and_then(|d| d.model.as_deref());
                    let dispatch_effort = dispatched.as_ref().and_then(|d| d.effort.as_deref());
                    if self.backend == Backend::Codex {
                        let seed_model = dispatch_model
                            .or(self.saved_preferences.model.as_deref())
                            .or(self.default_model.as_deref());
                        let seed_effort = dispatch_effort
                            .or(self.saved_preferences.effort.as_deref())
                            .or(self.default_effort.as_deref());
                        if !self.catalog.models.is_empty() && self.catalog.model_cursor.is_none() {
                            conversation.model =
                                sessions::resolve_model(&self.catalog.models, seed_model, None)
                                    .map(|model| model.id.clone());
                            conversation.effort = sessions::resolve_effort(
                                &self.catalog.models,
                                seed_model,
                                seed_effort,
                                None,
                                None,
                            )
                            .map(str::to_owned);
                        } else {
                            conversation.model = seed_model.map(str::to_owned);
                            conversation.effort = seed_effort.map(str::to_owned);
                        }
                    } else {
                        let preferred_mode = if self.plan_only {
                            None
                        } else {
                            self.saved_preferences.mode.clone()
                        };
                        let seed_model = dispatch_model
                            .map(str::to_owned)
                            .or_else(|| self.saved_preferences.model.clone());
                        let seed_effort = dispatch_effort
                            .map(str::to_owned)
                            .or_else(|| self.saved_preferences.effort.clone());
                        conversation.mode.clone_from(&preferred_mode);
                        conversation.model.clone_from(&seed_model);
                        conversation.effort.clone_from(&seed_effort);
                        defer_send = send && !self.saved_preferences.is_empty();
                        conversation.pending_restore = PendingRestore {
                            mode: preferred_mode,
                            model: seed_model,
                            effort: seed_effort,
                            send_after_restore: defer_send,
                            ..PendingRestore::default()
                        };
                    }
                } else if let Some(saved) = saved_session_prefs {
                    if let Some(permissions) = saved.permissions {
                        conversation.permissions = permissions;
                    } else if !is_existing {
                        conversation.permissions = self.permissions;
                    }
                    if let Some(skip_permissions) = saved.skip_permissions {
                        conversation.skip_permissions = skip_permissions;
                    } else if !is_existing {
                        conversation.skip_permissions = self.antigravity_skip_permissions;
                    }
                    if self.backend == Backend::Codex {
                        conversation.pending_restore = PendingRestore::default();
                        if let Some(seed_model) = saved.model.as_deref() {
                            let seed_effort = saved.effort.as_deref();
                            if !self.catalog.models.is_empty() && self.catalog.model_cursor.is_none()
                            {
                                conversation.model =
                                    sessions::resolve_model(&self.catalog.models, Some(seed_model), None)
                                        .map(|model| model.id.clone());
                                conversation.effort = sessions::resolve_effort(
                                    &self.catalog.models,
                                    Some(seed_model),
                                    seed_effort,
                                    None,
                                    None,
                                )
                                .map(str::to_owned);
                            } else {
                                conversation.model = Some(seed_model.to_owned());
                                conversation.effort = seed_effort.map(str::to_owned);
                            }
                        } else if let Some(seed_effort) = saved.effort {
                            conversation.effort = Some(seed_effort);
                        } else if conversation.model.is_none()
                            && conversation.session.model.is_some()
                        {
                            conversation.model = conversation.session.model.clone();
                            conversation.effort = conversation.session.effort.clone();
                        }
                    } else {
                        let preferred_mode = if self.plan_only {
                            None
                        } else {
                            saved.mode
                        };
                        if let Some(mode) = &preferred_mode {
                            conversation.mode = Some(mode.clone());
                        }
                        if let Some(model) = &saved.model {
                            conversation.model = Some(model.clone());
                        }
                        if let Some(effort) = &saved.effort {
                            conversation.effort = Some(effort.clone());
                        }
                        let has_restore = preferred_mode.is_some()
                            || saved.model.is_some()
                            || saved.effort.is_some();
                        defer_send = send && has_restore;
                        conversation.pending_restore = if has_restore {
                            PendingRestore {
                                mode: preferred_mode,
                                model: saved.model,
                                effort: saved.effort,
                                send_after_restore: defer_send,
                                ..PendingRestore::default()
                            }
                        } else {
                            PendingRestore::default()
                        };
                        if conversation.model.is_none() && conversation.session.model.is_some() {
                            conversation.model = conversation.session.model.clone();
                            conversation.effort = conversation.session.effort.clone();
                        }
                    }
                } else {
                    if !is_existing {
                        conversation.permissions = self.permissions;
                        conversation.skip_permissions = self.antigravity_skip_permissions;
                    }
                    conversation.pending_restore = PendingRestore::default();
                    if conversation.model.is_none() && conversation.session.model.is_some() {
                        conversation.model = conversation.session.model.clone();
                        conversation.effort = conversation.session.effort.clone();
                    }
                }
                if !history.is_empty() && conversation.running.is_none() {
                    conversation.system_prompt_sent = true;
                    conversation.transcript.clear();
                    conversation.changes.clear();
                    conversation.change_turn = None;
                    conversation.turn_changes.clear();
                    conversation.turn_change_order.clear();
                    let root = self.root.as_deref();
                    let last_turn = history.last().map(|turn| turn.key.clone());
                    if last_turn != conversation.finished {
                        conversation.timing = None;
                    }
                    for turn in history {
                        for item in turn.items {
                            if item.kind == ItemKind::FileChange
                                && item.status == "completed"
                                && let Some(root) = root
                            {
                                for (path, stat) in editor::reported_changes(root, &item) {
                                    if Some(&turn.key) == last_turn.as_ref() {
                                        conversation.note_change(&turn.key, path, true, stat);
                                    } else {
                                        conversation.note_turn_change(&turn.key, path, true, stat);
                                    }
                                }
                            }
                            let mut card = Card::new(
                                turn.key.clone(),
                                item,
                                turn.status != TurnStatus::Running,
                            );
                            card.turn_finished = turn.status != TurnStatus::Running;
                            conversation.transcript.push(card);
                        }
                        conversation.status = Some(turn.status);
                        if turn.status == TurnStatus::Running {
                            conversation.running = Some(turn.key);
                            conversation.last_activity = Some(Instant::now());
                            conversation.turn_has_output = true;
                        } else {
                            conversation.finished = Some(turn.key);
                        }
                    }
                }
                if is_new {
                    self.record_conversation_session_preferences(&key);
                }
                if is_preload {
                    self.limit_transcripts();
                    return;
                }
                self.touch_conversation(&key);
                self.select(key.clone());
                self.limit_transcripts();
                if std::mem::take(&mut self.deferred_discover) {
                    self.refresh_history();
                    if self.backend == Backend::Codex {
                        self.discover_models();
                        self.discover_skills();
                        if self.rate_limits_request.is_none() {
                            self.rate_limits_request = self.submit(Command::RateLimits);
                            self.rate_limits_refresh =
                                Some(Instant::now() + Duration::from_secs(60));
                        }
                    }
                }
                self.prewarm_unloaded_tabs();
                if let Some(dispatch) = dispatched {
                    self.send_message(
                        &key,
                        QueuedMessage {
                            text: dispatch.brief,
                            attachments: Vec::new(),
                            images: Vec::new(),
                        },
                        None,
                    );
                    if !self.dispatch_queue.is_empty()
                        && self.connection == Connection::Ready
                        && self.opening.is_none()
                    {
                        self.start_next_dispatch();
                    }
                } else if send && !defer_send {
                    self.send();
                } else {
                    self.maybe_complete_pending_retry();
                }
            }
            _ => unreachable!("session handler received another event"),
        }
    }

    pub(super) fn handle_session_models(&mut self, event: Event) {
        match event {
            Event::SessionModels {
                session,
                models,
                current_model,
                current_effort,
            } => {
                let is_selected_session = self.selected.as_deref() == Some(session.as_str());
                let update_catalog = is_selected_session || self.catalog.models.is_empty();
                if update_catalog {
                    self.catalog.models = models.clone();
                }
                let mut apply_model = None;
                let mut apply_effort = None;
                let mut trigger_deferred_send = false;
                let mut should_record = false;
                let mut effective_model = current_model.clone();
                let mut effective_effort = current_effort.clone();
                if let Some(conv) = self.conversations.get_mut(&session) {
                    conv.model = current_model;
                    conv.effort = current_effort;

                    if let Some(target_model) = conv.pending_restore.model.take() {
                        if models.iter().any(|model| model.id == target_model) {
                            if conv.model.as_deref() != Some(target_model.as_str()) {
                                conv.model = Some(target_model.clone());
                                conv.pending_restore.awaiting_model = Some(target_model.clone());
                                apply_model = Some(target_model);
                            }
                        } else if models.is_empty() {
                            conv.pending_restore.model = Some(target_model);
                        } else {
                            conv.pending_restore.effort = None;
                        }
                    }

                    let waiting_for_model = if let Some(expected) =
                        conv.pending_restore.awaiting_model.clone()
                    {
                        if apply_model.is_none() && conv.model.as_deref() == Some(expected.as_str())
                        {
                            conv.pending_restore.awaiting_model = None;
                            conv.pending_restore.model_request = None;
                            false
                        } else {
                            conv.model = Some(expected);
                            if let Some(target_effort) = conv.pending_restore.effort.clone() {
                                conv.effort = Some(target_effort);
                            }
                            true
                        }
                    } else {
                        false
                    };

                    if apply_model.is_none()
                        && !waiting_for_model
                        && let Some(target_effort) = conv.pending_restore.effort.take()
                    {
                        let active_model = models
                            .iter()
                            .find(|model| Some(model.id.as_str()) == conv.model.as_deref());
                        if let Some(model) = active_model {
                            if model.efforts.iter().any(|effort| effort == &target_effort)
                                && conv.effort.as_deref() != Some(target_effort.as_str())
                            {
                                conv.effort = Some(target_effort.clone());
                                conv.pending_restore.awaiting_effort = Some(target_effort.clone());
                                apply_effort = Some(target_effort);
                            }
                        } else if models.is_empty() {
                            conv.pending_restore.effort = Some(target_effort);
                        }
                    }

                    if apply_effort.is_none()
                        && !waiting_for_model
                        && let Some(expected) = conv.pending_restore.awaiting_effort.clone()
                    {
                        if conv.effort.as_deref() == Some(expected.as_str()) {
                            conv.pending_restore.awaiting_effort = None;
                            conv.pending_restore.effort_request = None;
                        } else {
                            conv.effort = Some(expected);
                        }
                    }

                    effective_model.clone_from(&conv.model);
                    effective_effort.clone_from(&conv.effort);
                    should_record = apply_model.is_none()
                        && apply_effort.is_none()
                        && conv.pending_restore.model.is_none()
                        && conv.pending_restore.awaiting_model.is_none()
                        && conv.pending_restore.effort.is_none()
                        && conv.pending_restore.awaiting_effort.is_none();

                    if is_selected_session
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
                if !is_selected_session && self.selected.is_none() && update_catalog {
                    self.default_model = effective_model;
                    self.default_effort = effective_effort;
                }
                if let Some(model) = apply_model {
                    if let Some(req_id) = self.submit(Command::SetModel {
                        session: session.clone(),
                        model,
                    }) {
                        if let Some(conv) = self.conversations.get_mut(&session) {
                            conv.pending_restore.model_request = Some(req_id);
                        }
                    } else if let Some(conv) = self.conversations.get_mut(&session) {
                        conv.pending_restore.awaiting_model = None;
                        conv.pending_restore.effort = None;
                        if is_selected_session
                            && conv.pending_restore.send_after_restore
                            && !conv.pending_restore.has_pending_work()
                        {
                            conv.pending_restore.send_after_restore = false;
                            trigger_deferred_send = true;
                        }
                    }
                }
                if let Some(effort) = apply_effort {
                    if let Some(req_id) = self.submit(Command::SetEffort {
                        session: session.clone(),
                        effort,
                    }) {
                        if let Some(conv) = self.conversations.get_mut(&session) {
                            conv.pending_restore.effort_request = Some(req_id);
                        }
                    } else if let Some(conv) = self.conversations.get_mut(&session) {
                        conv.pending_restore.awaiting_effort = None;
                    }
                }
                if trigger_deferred_send {
                    self.send();
                } else {
                    self.maybe_complete_pending_retry();
                }
            }
            _ => unreachable!("session model handler received another event"),
        }
    }
}
