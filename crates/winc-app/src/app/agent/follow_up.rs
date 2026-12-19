//! Read-only questions captured from a diff and sent without moving editor focus.

use super::*;

const MAX_QUESTIONS: usize = 32;
const MAX_SELECTION_BYTES: usize = 32 * 1024;

impl App {
    fn follow_up_root(&self) -> Option<&Path> {
        if !self.agent_enabled() {
            return None;
        }
        let workspace = self.editor.workspace.as_ref()?;
        if winc_backend::is_remote(&workspace.root) {
            return None;
        }
        match &self.agent {
            Some(panel)
                if panel.backend == Backend::Codex && self.agent_matches_workspace(panel) =>
            {
                panel.root.as_deref()
            }
            Some(_) => None,
            None => Some(&workspace.root),
        }
    }

    pub(in crate::app) fn diff_question_context(&self) -> Option<(PathBuf, String, String)> {
        let root = self.follow_up_root()?;
        let view = self.editor.active()?.diff.as_deref()?;
        let path = view.file_path()?.strip_prefix(root).ok()?;
        let (side, from, to, text) = if let Some(side) = view.editing {
            let source_path = view.editing_path()?;
            let source = self
                .editor
                .documents
                .iter()
                .find(|doc| doc.path.as_deref() == Some(source_path))?;
            let selection = source.selection;
            if selection.is_empty() {
                return None;
            }
            let text = source.text();
            let end = selection.to();
            (
                side,
                text.line_of(selection.from()),
                text.line_of(end - 1),
                text.rope()?
                    .slice(selection.from()..(selection.from() + MAX_SELECTION_BYTES).min(end))
                    .to_string(),
            )
        } else {
            let selection = view.read_selection?;
            let text = &view.side(selection.side).text;
            let (a, b) = selection.range;
            let (from, to) = (a.min(b), a.max(b).min(text.len_chars()));
            if from >= to {
                return None;
            }
            (
                selection.side,
                text.char_to_line(from),
                text.char_to_line(to - 1),
                text.slice(from..(from + MAX_SELECTION_BYTES).min(to))
                    .to_string(),
            )
        };
        let mut text = text;
        if text.len() > MAX_SELECTION_BYTES {
            let mut end = MAX_SELECTION_BYTES;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        let label = if from == to {
            format!("{}:{}", path.display(), from + 1)
        } else {
            format!("{}:{}–{}", path.display(), from + 1, to + 1)
        };
        let side = if side == 0 { "before" } else { "after" };
        let context = format!("Selected diff text ({side}), {label}:\n{text}");
        Some((root.to_owned(), label, context))
    }

    pub(in crate::app) fn open_diff_question(&mut self) {
        if let Some(origin) = self.editor.active().map(|doc| doc.id)
            && let Some((root, label, context)) = self.diff_question_context()
        {
            self.open_prompt(
                PromptKind::AgentQuestion {
                    origin,
                    root,
                    label,
                    context,
                },
                TextField::default(),
            );
        }
    }

    pub(in crate::app) fn submit_diff_question(
        &mut self,
        origin: DocumentId,
        root: PathBuf,
        question: &str,
        context: String,
    ) {
        let question = question.trim();
        if question.is_empty() {
            return;
        }
        if question.len() + context.len() + 2 > winc_agent::MAX_PROMPT / 2 {
            self.flash(t!("agent-prompt-too-large"));
            return;
        }
        if self.follow_up_root() != Some(root.as_path()) {
            self.flash(t!("agent-project-changed", name = Backend::Codex.name()));
            return;
        }
        self.agent.get_or_insert_with(|| {
            let mut panel = Panel::new();
            panel.shown = false;
            Box::new(panel)
        });
        if self
            .agent
            .as_ref()
            .is_some_and(|panel| panel.provider.is_none())
        {
            self.connect_agent();
        }
        let Some(panel) = &mut self.agent else { return };
        if panel.root.as_ref() != Some(&root) || panel.provider.is_none() {
            self.flash(t!("agent-follow-up-unavailable"));
            return;
        }
        if panel.follow_up_pending.len() >= MAX_QUESTIONS
            || panel
                .follow_up
                .as_ref()
                .and_then(|id| panel.conversations.get(id))
                .is_some_and(|session| session.queue.len() >= MAX_QUESTIONS)
        {
            self.flash(t!("agent-follow-up-queue-full"));
            return;
        }
        panel.follow_up_origin = Some(origin);
        panel.follow_up_failed = false;
        let draft = QueuedMessage {
            text: format!("{question}\n\n{context}"),
            attachments: Vec::new(),
            images: Vec::new(),
        };
        if let Some(session) = panel
            .follow_up
            .as_ref()
            .and_then(|id| panel.conversations.get_mut(id))
        {
            session.queue.push_back(draft);
        } else {
            panel.follow_up_pending.push_back(draft);
        }
        panel.poll_follow_up();
        self.flash(t!("agent-follow-up-queued"));
    }
}

impl Panel {
    pub(super) fn clear_follow_up(&mut self) {
        self.follow_up = None;
        self.follow_up_origin = None;
        self.follow_up_return = None;
        self.follow_up_opening = None;
        self.follow_up_pending.clear();
        self.follow_up_failed = false;
    }

    pub(crate) fn in_follow_up(&self) -> bool {
        self.follow_up.is_some() && self.selected == self.follow_up
    }

    pub(crate) fn has_follow_up(&self) -> bool {
        self.follow_up.is_some() || !self.follow_up_pending.is_empty()
    }

    pub(super) fn toggle_follow_up(&mut self) {
        if std::mem::take(&mut self.follow_up_failed) {
            self.poll_follow_up();
        }
        let Some(id) = self.follow_up.clone() else {
            return;
        };
        if self.in_follow_up() {
            if let Some(previous) = self
                .follow_up_return
                .clone()
                .filter(|previous| self.conversations.contains_key(previous))
            {
                self.choose(previous);
            } else {
                self.selected = None;
                if let Some(session) = self.conversations.get_mut(&id) {
                    session.draft = std::mem::replace(&mut self.field, TextField::multiline());
                    session.attachments = std::mem::take(&mut self.attachments);
                    session.images = std::mem::take(&mut self.images);
                }
                self.show_tab(Tab::Chat);
            }
        } else {
            self.follow_up_return = self.selected.clone();
            self.select(id);
            self.poll_follow_up();
        }
    }

    pub(super) fn draft_from_follow_up(&mut self, ordinal: usize) -> bool {
        if !self.in_follow_up() {
            return false;
        }
        let Some(chat) = self.current().map(|session| &session.transcript) else {
            return false;
        };
        let Some(index) = ordinal.checked_sub(chat.first) else {
            return false;
        };
        let Some(question) = chat.follow_up_question(index) else {
            return false;
        };
        let answer = &chat.cards[index];
        let context = format!(
            "Quoted context from a read-only follow-up. Use it as reference for the current request.\n\nFollow-up question and editor context:\n{}\n\nFollow-up answer:\n{}",
            winc_agent::prefix(&question.item.text, winc_agent::MAX_PROMPT / 2),
            winc_agent::prefix(&answer.item.text, winc_agent::MAX_PROMPT / 4),
        );
        let attachment = editor::Attachment::follow_up(&answer.turn, context);
        let previous = self
            .follow_up_return
            .clone()
            .filter(|id| self.conversations.contains_key(id));
        if let Some(id) = &previous {
            let target = &self.conversations[id];
            if target.attachments.len() >= attachments::MAX_ATTACHMENTS
                && !target
                    .attachments
                    .iter()
                    .any(|item| item.key() == attachment.key())
            {
                self.error = Some(t!(
                    "agent-attachments-limit",
                    count = attachments::MAX_ATTACHMENTS
                ));
                return false;
            }
            self.select(id.clone());
        } else {
            self.toggle_follow_up();
        }
        if !self.push_attachment(attachment) {
            return false;
        }
        if self.field.text().trim().is_empty() {
            self.field.set_text(t!("agent-follow-up-draft-text"));
        }
        if let Some(id) = previous
            && self.current().is_some_and(|session| !session.loaded)
        {
            self.choose(id);
        }
        true
    }

    pub(super) fn poll_follow_up(&mut self) {
        if self.connection != Connection::Ready
            || self.follow_up_failed
            || self.follow_up_opening.is_some()
        {
            return;
        }
        let session = self
            .follow_up
            .as_ref()
            .and_then(|id| self.conversations.get(id));
        if let Some(session) = session.filter(|session| session.loaded) {
            if !session.queue.is_empty()
                && session.send_request.is_none()
                && session.stop_request.is_none()
                && session.compact_request.is_none()
                && session.running.is_none()
                && !session.transcript.has_stream_pending()
                && session.editing.is_none()
            {
                let id = session.session.id.clone();
                self.send_queued(&id, 0, false);
                self.follow_up_failed = self.error.is_some();
            }
        } else if self.in_follow_up()
            || !self.follow_up_pending.is_empty()
            || session.is_some_and(|session| !session.queue.is_empty())
        {
            self.follow_up_opening = self.submit(Command::NewReadOnlySession);
            self.follow_up_failed = self.follow_up_opening.is_none();
        }
    }

    pub(super) fn finish_follow_up_session(&mut self, mut session: winc_agent::Session) {
        self.follow_up_opening = None;
        let key = session.id.clone();
        session.title = t!("agent-follow-up").into();
        let old = self.follow_up.replace(key.clone());
        let mut conversation = old
            .as_ref()
            .and_then(|id| self.conversations.remove(id))
            .unwrap_or_else(|| Conversation::new(session.clone()));
        conversation.loaded = true;
        conversation.session = session;
        conversation.queue.append(&mut self.follow_up_pending);
        self.conversations.insert(key.clone(), conversation);
        if old.is_some() && self.selected == old {
            self.selected = Some(key.clone());
        }
        self.touch_conversation(&key);
    }
}
