//! Session management in the History tab: search filter, rename, archive, and fork (P0-4).

use std::collections::HashSet;

use super::*;

/// One merged history session entry annotated with its owning client backend.
#[derive(Clone, Copy)]
pub(crate) struct HistoryEntry<'a> {
    pub(crate) backend: Backend,
    pub(crate) session: &'a Session,
    pub(crate) active_backend: bool,
}

#[derive(Default)]
pub(crate) struct HistoryState {
    pub(crate) filter: TextField,
    pub(crate) filter_focused: bool,
    pub(crate) backend_filter: Option<Backend>,
    pub(crate) renaming: Option<(Backend, String, TextField)>,
}

impl Panel {
    pub(crate) fn backend_panel(&self, backend: Backend) -> Option<&Panel> {
        if self.backend == backend {
            Some(self)
        } else {
            self.parked_backends.get(&backend).map(Box::as_ref)
        }
    }

    pub(crate) fn backend_panel_mut(&mut self, backend: Backend) -> Option<&mut Panel> {
        if self.backend == backend {
            Some(self)
        } else {
            self.parked_backends.get_mut(&backend).map(Box::as_mut)
        }
    }

    pub(crate) fn parked_matches_workspace(&self, parked: &Panel) -> bool {
        if self.standalone != parked.standalone {
            return false;
        }
        match (&self.root, &parked.root) {
            (Some(a), Some(b)) => a == b || winc_editor::same_folder(a, b),
            _ => true,
        }
    }

    /// Returns merged history sessions across all clients matching the active backend filter
    /// and case-insensitive search query, sorted newest-first by `updated_at`.
    pub(crate) fn filtered_history_entries(&self) -> Vec<HistoryEntry<'_>> {
        let query = self.history_ui.filter.text().trim().to_ascii_lowercase();
        let backend_filter = self.history_ui.backend_filter;
        let mut sources: Vec<(&Panel, bool)> = Vec::with_capacity(Backend::ALL.len());
        sources.push((self, true));
        for backend in Backend::ALL {
            if backend == self.backend {
                continue;
            }
            if let Some(parked) = self.parked_backends.get(&backend)
                && self.parked_matches_workspace(parked)
            {
                sources.push((parked, false));
            }
        }
        let mut seen: HashSet<(Backend, &str)> = HashSet::new();
        let mut rows: Vec<(Option<i64>, usize, usize, HistoryEntry<'_>)> = Vec::new();
        for (panel, active_backend) in sources {
            if backend_filter.is_some_and(|wanted| wanted != panel.backend) {
                continue;
            }
            let backend_rank = if active_backend {
                0
            } else {
                Backend::ALL
                    .iter()
                    .position(|&b| b == panel.backend)
                    .map_or(Backend::ALL.len(), |idx| idx + 1)
            };
            let backend_name = panel.backend.name().to_ascii_lowercase();
            for (index, session) in panel.history().iter().enumerate() {
                // Freshly created sessions without any prompt are not worth listing.
                if session.title.trim().is_empty() {
                    continue;
                }
                if !query.is_empty()
                    && !session.title.to_ascii_lowercase().contains(&query)
                    && !session.id.to_ascii_lowercase().contains(&query)
                    && !backend_name.contains(&query)
                {
                    continue;
                }
                if !seen.insert((panel.backend, session.id.as_str())) {
                    continue;
                }
                rows.push((
                    session.updated_at,
                    index,
                    backend_rank,
                    HistoryEntry {
                        backend: panel.backend,
                        session,
                        active_backend,
                    },
                ));
            }
        }
        rows.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        rows.into_iter().map(|(_, _, _, entry)| entry).collect()
    }

    /// Returns history sessions matching the current case-insensitive search query.
    #[cfg(test)]
    pub(crate) fn filtered_history(&self) -> Vec<&Session> {
        self.filtered_history_entries()
            .into_iter()
            .map(|entry| entry.session)
            .collect()
    }

    /// Returns whether a text input inside the History tab currently owns keyboard input.
    pub(crate) fn history_field_focused(&self) -> bool {
        self.tab == Tab::History
            && (self.history_ui.renaming.is_some() || self.history_ui.filter_focused)
    }

    pub(super) fn history_active_field_mut(&mut self) -> Option<&mut TextField> {
        if self.tab != Tab::History {
            return None;
        }
        if let Some((_, _, field)) = &mut self.history_ui.renaming {
            return Some(field);
        }
        if self.history_ui.filter_focused {
            return Some(&mut self.history_ui.filter);
        }
        None
    }

    pub(super) fn clear_history_focus(&mut self) {
        self.history_ui.filter_focused = false;
        self.history_ui.renaming = None;
    }

    pub(super) fn focus_history_filter(&mut self) {
        self.history_ui.renaming = None;
        self.history_ui.filter_focused = true;
    }

    pub(super) fn clear_history_filter(&mut self) {
        self.history_ui.filter.set_text("");
        self.scroll = 0.0;
        self.history_ui.renaming = None;
        self.history_ui.filter_focused = true;
    }

    /// Returns `(backend, session_id)` of the first matching history row when pressing Enter
    /// inside the History search input.
    pub(crate) fn first_filtered_history(&self) -> Option<(Backend, String)> {
        if self.tab != Tab::History || self.history_ui.filter.text().trim().is_empty() {
            return None;
        }
        self.filtered_history_entries()
            .first()
            .map(|entry| (entry.backend, entry.session.id.clone()))
    }

    /// Starts inline renaming for one session row belonging to `backend` in the History tab.
    pub(super) fn start_rename_session_for(&mut self, backend: Backend, id: String) {
        let Some(target) = self.backend_panel(backend) else {
            return;
        };
        if !target.capabilities.rename {
            return;
        }
        let current_title = target
            .history()
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.title.clone())
            .or_else(|| {
                target
                    .conversations
                    .get(&id)
                    .map(|c| c.session.title.clone())
            })
            .unwrap_or_default();
        let mut field = TextField::default();
        field.set_text(&current_title);
        field.select_all();
        self.history_ui.filter_focused = false;
        self.history_ui.renaming = Some((backend, id, field));
    }

    /// Confirms an active inline rename and submits `Command::RenameSession`.
    pub(crate) fn commit_rename_session(&mut self) -> bool {
        let Some((backend, session, field)) = self.history_ui.renaming.take() else {
            return false;
        };
        let title = field.text().trim().to_owned();
        if title.is_empty() {
            return true;
        }
        if let Some(target) = self.backend_panel_mut(backend) {
            let display = target.apply_user_title(&session, &title).unwrap_or(title);
            target.submit(Command::RenameSession {
                session,
                title: display,
            });
        }
        true
    }

    /// Cancels inline rename or unfocuses/clears the history search box on Escape.
    pub(crate) fn cancel_history_input(&mut self) -> bool {
        if self.tab != Tab::History {
            return false;
        }
        if self.history_ui.renaming.take().is_some() {
            return true;
        }
        if self.history_ui.filter_focused {
            if !self.history_ui.filter.text().is_empty() {
                self.history_ui.filter.set_text("");
                self.scroll = 0.0;
            } else {
                self.history_ui.filter_focused = false;
            }
            return true;
        }
        false
    }

    /// Returns whether the backend can fork a session.
    pub(crate) fn can_fork(&self) -> bool {
        self.connection == Connection::Ready && self.opening.is_none() && self.capabilities.fork
    }

    /// Returns whether `backend` has pending work on session `id`.
    pub(crate) fn pending_for(&self, backend: Backend, id: &str) -> bool {
        self.backend_panel(backend)
            .is_some_and(|panel| panel.pending(id))
    }

    /// Forks a session by ID and switches to it once opened.
    pub(super) fn fork_session(&mut self, id: String) -> bool {
        if !self.can_fork() {
            return false;
        }
        let Some(request) = self.submit(Command::ForkSession(id)) else {
            return false;
        };
        self.opening = Some(Opening {
            request,
            send: false,
            is_new: false,
        });
        true
    }

    /// Forks the currently active conversation.
    pub(super) fn fork_current_session(&mut self) -> bool {
        let Some(id) = self.selected.clone() else {
            return false;
        };
        self.fork_session(id)
    }

    /// Archives a session belonging to `backend` and removes it from its catalog.
    pub(super) fn archive_session_for(&mut self, backend: Backend, id: String) {
        if self
            .history_ui
            .renaming
            .as_ref()
            .is_some_and(|(b, renaming_id, _)| *b == backend && renaming_id == &id)
        {
            self.history_ui.renaming = None;
        }
        if let Some(target) = self.backend_panel_mut(backend) {
            target.archive_session(id);
        }
    }

    /// Archives a session and removes it from the local catalog.
    pub(super) fn archive_session(&mut self, id: String) {
        if !self.capabilities.archive || self.connection != Connection::Ready || self.pending(&id) {
            return;
        }
        if self.submit(Command::ArchiveSession(id.clone())).is_some() {
            self.session_archived(&id);
        }
    }

    /// Handles `Event::SessionArchived` (or local optimistic archive removal).
    pub(super) fn session_archived(&mut self, id: &str) {
        self.catalog.history.retain(|entry| entry.id != id);
        self.conversations.remove(id);
        self.approvals
            .retain(|approval| approval.turn.session != id);
        self.elicitations
            .retain(|draft| draft.request.session != id);
        if self.selected.as_deref() == Some(id) {
            self.selected = None;
            self.field.set_text("");
            self.attachments.clear();
            self.images.clear();
            self.selection = None;
        }
        if self
            .history_ui
            .renaming
            .as_ref()
            .is_some_and(|(b, renaming_id, _)| *b == self.backend && renaming_id == id)
        {
            self.history_ui.renaming = None;
        }
    }
}
