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
                    self.selected = None;
                    self.error = None;
                    if self.connection == Connection::Ready {
                        self.new_conversation(false);
                    }
                    return;
                }
                if self.catalog.skills_request == Some(id) {
                    self.catalog.skills_request = None;
                    return;
                }
                self.error = Some(failure(self.backend, error));
                if self.follow_up_opening == Some(id) {
                    self.follow_up_opening = None;
                    self.follow_up_failed = true;
                    return;
                }
                self.catalog_failed(id);
                if self.opening.is_some_and(|opening| opening.request == id) {
                    self.opening = None;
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
