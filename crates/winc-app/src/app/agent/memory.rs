//! Memory budgeting, LRU conversation unloading, and checkpoint eviction for the Agent panel.

use super::*;

pub(super) const PANEL_BYTES: usize = 16 * 1024 * 1024;
pub(super) const MAX_INACTIVE_LOADED: usize = 3;
pub(super) const PANEL_CHECKPOINT_BYTES: usize = 8 * 1024 * 1024;

impl Panel {
    /// Marks a conversation as recently used for LRU residency tracking.
    pub(crate) fn touch_conversation(&mut self, id: &str) {
        self.access_seq = self.access_seq.saturating_add(1);
        if let Some(session) = self.conversations.get_mut(id) {
            session.last_used = self.access_seq;
        }
    }

    /// Drops cached card layouts and interactive hit rectangles across all conversations.
    pub(crate) fn clear_render_caches(&mut self) {
        for session in self.conversations.values_mut() {
            session.transcript.clear_layouts();
        }
        self.hits.clear();
        self.text_hits.clear();
    }

    /// Unloads oldest inactive conversations beyond [`MAX_INACTIVE_LOADED`].
    pub(crate) fn evict_inactive_conversations(&mut self) {
        let mut candidates: Vec<(u64, String)> = self
            .conversations
            .iter()
            .filter_map(|(id, session)| {
                let protected = self.selected.as_deref() == Some(id.as_str())
                    || self.follow_up.as_deref() == Some(id.as_str())
                    || !session.loaded
                    || (session.transcript.cards.is_empty() && session.turn_checkpoints.is_empty())
                    || session.running.is_some()
                    || session.send_request.is_some()
                    || session.stop_request.is_some()
                    || session.older_request.is_some()
                    || session.compact_request.is_some()
                    || !session.queue.is_empty()
                    || session.editing.is_some()
                    || !session.draft.text().is_empty()
                    || !session.attachments.is_empty()
                    || !session.images.is_empty()
                    || self.pending(id);
                (!protected).then(|| (session.last_used, id.clone()))
            })
            .collect();
        if candidates.len() <= MAX_INACTIVE_LOADED {
            return;
        }
        candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let evict_count = candidates.len() - MAX_INACTIVE_LOADED;
        for (_, id) in candidates.into_iter().take(evict_count) {
            if let Some(session) = self.conversations.get_mut(&id) {
                session.transcript.clear();
                session.older_cursor = None;
                session.history_trimmed = None;
                session.changes.clear();
                session.change_turn = None;
                session.turn_changes.clear();
                session.turn_change_order.clear();
                session.turn_checkpoints.clear();
                session.turn_checkpoint_order.clear();
                session.loaded = false;
            }
        }
    }

    /// Trims oldest revert checkpoints across conversations to stay within [`PANEL_CHECKPOINT_BYTES`].
    pub(crate) fn limit_checkpoints(&mut self) {
        let mut total: usize = self
            .conversations
            .values()
            .flat_map(|session| session.turn_checkpoints.values())
            .map(TurnCheckpoint::byte_len)
            .sum();
        while total > PANEL_CHECKPOINT_BYTES {
            let victim = self
                .conversations
                .iter()
                .filter(|(_, session)| !session.turn_checkpoints.is_empty())
                .min_by_key(|(id, session)| {
                    (
                        self.selected.as_deref() == Some(id.as_str()),
                        session.running.is_some(),
                        session.last_used,
                        id.as_str(),
                    )
                })
                .map(|(id, _)| id.clone());
            let Some(victim_id) = victim else {
                break;
            };
            let Some(session) = self.conversations.get_mut(&victim_id) else {
                break;
            };
            if let Some(turn) = session.turn_checkpoint_order.pop_front() {
                if let Some(removed) = session.turn_checkpoints.remove(&turn) {
                    total = total.saturating_sub(removed.byte_len());
                }
            } else {
                let cleared: usize = session
                    .turn_checkpoints
                    .values()
                    .map(TurnCheckpoint::byte_len)
                    .sum();
                session.turn_checkpoints.clear();
                total = total.saturating_sub(cleared);
            }
        }
    }

    /// Enforces LRU session unloading, checkpoint limits, and panel-wide transcript byte caps.
    pub(crate) fn limit_transcripts(&mut self) {
        self.evict_inactive_conversations();
        self.limit_checkpoints();
        let mut total = 0;
        for session in self.conversations.values_mut() {
            let chat = &mut session.transcript;
            while chat.bytes > MAX_TRANSCRIPT_BYTES {
                chat.pop_front();
            }
            total += chat.bytes;
        }
        if total > PANEL_BYTES {
            for session in self.conversations.values_mut().filter(|session| {
                self.selected.as_ref() != Some(&session.session.id) && session.running.is_none()
            }) {
                while total > PANEL_BYTES {
                    let Some(card) = session.transcript.pop_front() else {
                        break;
                    };
                    total -= card.item.text.len() + card.item.output.len();
                }
            }
        }
        while total > PANEL_BYTES {
            let Some(session) = self
                .conversations
                .values_mut()
                .max_by_key(|s| s.transcript.cards.len())
            else {
                break;
            };
            let Some(card) = session.transcript.pop_front() else {
                break;
            };
            total -= card.item.text.len() + card.item.output.len();
        }
    }
}
