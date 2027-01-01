//! Connection and request-failure event handling.

use super::*;

impl Panel {
    pub(super) fn handle_request_failed(&mut self, event: Event) {
        match event {
            Event::RequestFailed(id, error) => {
                if self.rate_limits_request == Some(id) {
                    self.rate_limits_request = None;
                    return;
                }
                if self.auto_resume_request == Some(id) {
                    self.auto_resume_request = None;
                    if self.opening.is_some_and(|opening| opening.request == id) {
                        self.opening = None;
                    }
                    // 若自动恢复失败的是从未加载出历史、且无草稿/队列/运行任务的空占位会话
                    // （例如重启前未发过消息、provider 未落盘的空会话），直接原地移除并继承其排序号，
                    // 避免每次重启或切换都不断堆积多个空会话 Tab。
                    if let Some(dead_id) = self.selected.take()
                        && let Some(dead) = self.conversations.get(&dead_id)
                        && !dead.loaded
                        && dead.transcript.cards.is_empty()
                        && dead.running.is_none()
                        && dead.send_request.is_none()
                        && dead.queue.is_empty()
                        && dead.editing.is_none()
                        && dead.draft.text().is_empty()
                        && dead.attachments.is_empty()
                        && dead.images.is_empty()
                        && let Some(removed) = self.conversations.remove(&dead_id)
                    {
                        self.pending_session_order = Some(removed.order);
                    }
                    self.error = None;
                    if self.connection == Connection::Ready && self.auto_create_session {
                        self.new_conversation(false);
                    }
                    return;
                }
                if self.catalog.skills_request == Some(id) {
                    self.catalog.skills_request = None;
                    return;
                }
                if self.preload_requests.remove(&id).is_some() {
                    // 后台静默预热失败不打扰当前会话，等待用户点击时再重试。
                    return;
                }
                let dispatch_error_code = match &error {
                    Failure::ExecutableNotFound => "executable_not_found",
                    _ => "failed",
                };
                self.error = Some(failure(self.backend, error));
                if self.follow_up_opening == Some(id) {
                    self.follow_up_opening = None;
                    self.follow_up_failed = true;
                    return;
                }
                self.catalog_failed(id);
                if self.opening.is_some_and(|opening| opening.request == id) {
                    self.opening = None;
                    if self.dispatch_opening {
                        self.reject_head_dispatch(dispatch_error_code);
                        if self.connection == Connection::Ready {
                            self.start_next_dispatch();
                        }
                        return;
                    }
                }
                if self
                    .follow_up
                    .as_ref()
                    .and_then(|id| self.conversations.get(id))
                    .and_then(|session| session.send_request.as_ref())
                    .is_some_and(|sent| sent.id == id)
                {
                    self.follow_up_failed = true;
                }
                let mut trigger_deferred_send = false;
                let selected = self.selected.clone();
                for session in self.conversations.values_mut() {
                    if session.compact_request == Some(id) {
                        session.compact_request = None;
                        session.fail_auto_compaction();
                        if session.running.is_none() && session.send_request.is_none() {
                            session.last_activity = None;
                        }
                    }
                    if session.pending_restore.mode_request == Some(id) {
                        session.pending_restore.mode_request = None;
                        session.pending_restore.awaiting_mode = None;
                    }
                    if session.pending_restore.model_request == Some(id) {
                        session.pending_restore.model_request = None;
                        session.pending_restore.awaiting_model = None;
                        session.pending_restore.effort = None;
                        session.pending_restore.awaiting_effort = None;
                        session.pending_restore.effort_request = None;
                    }
                    if session.pending_restore.effort_request == Some(id) {
                        session.pending_restore.effort_request = None;
                        session.pending_restore.awaiting_effort = None;
                    }
                    if selected.as_deref() == Some(session.session.id.as_str())
                        && session.pending_restore.send_after_restore
                        && !session.pending_restore.has_pending_work()
                    {
                        session.pending_restore.send_after_restore = false;
                        trigger_deferred_send = true;
                    }
                    if let Some(sent) = session
                        .send_request
                        .as_ref()
                        .filter(|sent| sent.id == id && sent.queued)
                    {
                        session.queue.push_front(QueuedMessage {
                            text: sent.text.clone(),
                            attachments: sent.attachments.clone(),
                            images: sent.images.clone(),
                        });
                        session.status = Some(TurnStatus::Failed);
                    }
                    if session
                        .send_request
                        .as_ref()
                        .is_some_and(|sent| sent.id == id)
                        && session.send_request.take().is_some_and(|sent| !sent.steer)
                    {
                        session.status = Some(TurnStatus::Failed);
                        if session.running.is_none() {
                            session.last_activity = None;
                        }
                    }
                    if session.older_request == Some(id) {
                        session.older_request = None;
                    }
                    if session.stop_request == Some(id) {
                        session.stop_request = None;
                        session.stop_requested_at = None;
                        if session.running.is_some() {
                            session.stop_failed = true;
                        }
                    }
                }
                if trigger_deferred_send {
                    self.send();
                } else {
                    self.maybe_complete_pending_retry();
                }
            }
            _ => unreachable!("request failure handler received another event"),
        }
    }
}
