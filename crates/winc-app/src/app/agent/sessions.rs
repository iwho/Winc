//! Project history, model choices, and draft isolation across loaded Codex threads.

use winc_agent::Model;

use super::*;

pub(super) fn prompt_title(prompt: &str) -> Option<String> {
    let line = prompt
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    Some(winc_agent::prefix(line, 512).to_owned())
}

const MAX_HISTORY: usize = 250;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Tab {
    #[default]
    Chat,
    Changes,
    History,
    Models,
    Backends,
}

#[derive(Default)]
pub(crate) struct Catalog {
    pub(super) history: Vec<Session>,
    pub(super) models: Vec<Model>,
    pub(super) skills: Vec<SlashCommand>,
    history_cursor: Option<String>,
    pub(super) model_cursor: Option<String>,
    history_request: Option<u64>,
    history_reset: bool,
    model_request: Option<u64>,
    model_reset: bool,
    pub(super) skills_request: Option<u64>,
}

pub(super) fn resolve_model<'a>(
    models: &'a [Model],
    session_model: Option<&str>,
    default_model: Option<&str>,
) -> Option<&'a Model> {
    let chosen = session_model.or(default_model);
    models
        .iter()
        .find(|model| Some(model.id.as_str()) == chosen)
        .or_else(|| models.iter().find(|model| model.is_default))
        .or_else(|| models.first())
}

pub(super) fn resolve_effort<'a>(
    models: &'a [Model],
    session_model: Option<&str>,
    session_effort: Option<&str>,
    default_model: Option<&str>,
    default_effort: Option<&str>,
) -> Option<&'a str> {
    let model = resolve_model(models, session_model, default_model)?;
    let chosen_model = session_model.or(default_model);
    if Some(model.id.as_str()) == chosen_model {
        let candidate = session_effort.or(default_effort);
        model
            .efforts
            .iter()
            .find(|item| Some(item.as_str()) == candidate)
            .map(String::as_str)
            .or(model.default_effort.as_deref())
    } else {
        model.default_effort.as_deref().or_else(|| {
            model
                .efforts
                .iter()
                .find(|item| Some(item.as_str()) == default_effort)
                .map(String::as_str)
        })
    }
}

impl Panel {
    pub(crate) fn history(&self) -> &[Session] {
        &self.catalog.history
    }

    pub(crate) fn models(&self) -> &[Model] {
        &self.catalog.models
    }

    pub(crate) fn skills(&self) -> &[SlashCommand] {
        &self.catalog.skills
    }

    pub(crate) fn selected_id(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub(super) fn model_for(&self, session: Option<&Conversation>) -> Option<&Model> {
        resolve_model(
            self.models(),
            session.and_then(|s| s.model.as_deref()),
            self.default_model.as_deref(),
        )
    }

    pub(super) fn effort_for<'a>(&'a self, session: Option<&'a Conversation>) -> Option<&'a str> {
        resolve_effort(
            self.models(),
            session.and_then(|s| s.model.as_deref()),
            session.and_then(|s| s.effort.as_deref()),
            self.default_model.as_deref(),
            self.default_effort.as_deref(),
        )
    }

    pub(crate) fn model(&self) -> Option<&Model> {
        self.model_for(self.current())
    }

    pub(crate) fn effort(&self) -> Option<&str> {
        self.effort_for(self.current())
    }

    pub(crate) fn more(&self) -> bool {
        match self.tab {
            Tab::History => {
                let filter = self.history_ui.backend_filter;
                let active_has = filter.is_none_or(|b| b == self.backend)
                    && self.catalog.history_cursor.is_some();
                active_has
                    || self.parked_backends.values().any(|parked| {
                        filter.is_none_or(|b| b == parked.backend)
                            && self.parked_matches_workspace(parked)
                            && parked.catalog.history_cursor.is_some()
                    })
            }
            Tab::Models => self.catalog.model_cursor.is_some(),
            _ => false,
        }
    }

    /// Returns whether any backend matching the current History filter is still connecting
    /// or waiting for a `Command::History` response.
    pub(crate) fn history_loading(&self) -> bool {
        let filter = self.history_ui.backend_filter;
        let active_loading = filter.is_none_or(|b| b == self.backend)
            && (self.connection == Connection::Connecting
                || self.catalog.history_request.is_some());
        active_loading
            || self.parked_backends.values().any(|parked| {
                filter.is_none_or(|b| b == parked.backend)
                    && self.parked_matches_workspace(parked)
                    && (parked.connection == Connection::Connecting
                        || parked.catalog.history_request.is_some())
            })
    }

    pub(crate) fn pending(&self, id: &str) -> bool {
        self.approvals
            .iter()
            .any(|approval| approval.turn.session == id)
            || self
                .elicitations
                .iter()
                .any(|draft| draft.request.session == id)
            || self.conversations.get(id).is_some_and(|session| {
                session.running.is_some() || session.compact_request.is_some()
            })
    }

    pub(crate) fn token_summary(&self) -> Option<(String, Option<f32>)> {
        let (total, last, window) = self.current()?.tokens;
        let window = window.filter(|&window| window > 0);
        if total == 0 && window.is_none() {
            return None;
        }
        let compact = |value: u64| {
            if value >= 1_000_000 {
                format!("{:.1}M", value as f64 / 1_000_000.0)
            } else if value > 1000 {
                format!("{:.1}k", value as f64 / 1000.0)
            } else {
                value.to_string()
            }
        };
        let last_label = compact(last);
        let window_label = window.map(compact);
        let label = match window_label.as_deref() {
            Some(window) => t!(
                "agent-tokens-window",
                current = last_label.as_str(),
                window = window
            ),
            None => t!("agent-tokens", current = last_label.as_str()),
        };
        // Total is cumulative across requests. The latest request reflects context usage.
        let fraction = window.map(|window| (last as f64 / window as f64).min(1.0) as f32);
        Some((label, fraction))
    }

    pub(crate) fn writer_count(&self) -> usize {
        self.conversations
            .values()
            .filter(|s| s.running.is_some() || s.send_request.is_some())
            .count()
    }

    pub(super) fn catalog_ready(&self) -> bool {
        self.catalog.model_request.is_none()
            || (self.catalog.model_reset && !self.catalog.models.is_empty())
    }

    pub(super) fn discover(&mut self) {
        self.refresh_history();
        if self.backend == Backend::Codex {
            self.discover_models();
            self.discover_skills();
        }
    }

    pub(super) fn discover_models(&mut self) {
        if self.backend == Backend::Codex
            && self.catalog.model_request.is_none()
            && self.catalog.models.is_empty()
        {
            self.refresh_models();
        }
    }

    fn refresh_models(&mut self) {
        if self.backend == Backend::Codex
            && self.catalog.model_request.is_none()
            && let Some(id) = self.submit(Command::Models(None))
        {
            self.catalog.model_request = Some(id);
            self.catalog.model_reset = true;
        }
    }

    pub(super) fn discover_skills(&mut self) {
        if self.backend == Backend::Codex && self.catalog.skills_request.is_none() {
            self.catalog.skills_request = self.submit(Command::Skills);
        }
    }

    pub(super) fn refresh_history(&mut self) {
        if self.catalog.history_request.is_none()
            && let Some(id) = self.submit(Command::History(None))
        {
            self.catalog.history_request = Some(id);
            self.catalog.history_reset = true;
        }
    }

    pub(super) fn next_page(&mut self) {
        match self.tab {
            Tab::History => {
                let filter = self.history_ui.backend_filter;
                if filter.is_none_or(|b| b == self.backend)
                    && self.catalog.history_request.is_none()
                    && let Some(cursor) = self.catalog.history_cursor.clone()
                    && let Some(id) = self.submit(Command::History(Some(cursor)))
                {
                    self.catalog.history_request = Some(id);
                    self.catalog.history_reset = false;
                }
                let root = self.root.clone();
                let standalone = self.standalone;
                for parked in self.parked_backends.values_mut() {
                    if filter.is_some_and(|b| b != parked.backend)
                        || parked.standalone != standalone
                        || match (&root, &parked.root) {
                            (Some(a), Some(b)) => a != b && !winc_editor::same_folder(a, b),
                            _ => false,
                        }
                    {
                        continue;
                    }
                    if parked.catalog.history_request.is_none()
                        && let Some(cursor) = parked.catalog.history_cursor.clone()
                        && let Some(id) = parked.submit(Command::History(Some(cursor)))
                    {
                        parked.catalog.history_request = Some(id);
                        parked.catalog.history_reset = false;
                    }
                }
            }
            Tab::Models if self.catalog.model_request.is_none() => {
                if let Some(cursor) = self.catalog.model_cursor.clone() {
                    self.catalog.model_request = self.submit(Command::Models(Some(cursor)));
                }
            }
            _ => {}
        }
    }

    pub(super) fn history_received(
        &mut self,
        request: u64,
        sessions: Vec<Session>,
        cursor: Option<String>,
    ) {
        if self.catalog.history_request != Some(request) {
            return;
        }
        self.catalog.history_request = None;
        let reset = std::mem::take(&mut self.catalog.history_reset);
        if reset {
            let mut merged = Vec::new();
            for existing in &self.catalog.history {
                if self.conversations.contains_key(&existing.id)
                    && !sessions.iter().any(|entry| entry.id == existing.id)
                {
                    merged.push(existing.clone());
                }
            }
            self.catalog.history = merged;
        }
        for mut session in sessions {
            if session.title.trim().is_empty()
                && let Some(known) = self.conversations.get(&session.id)
                && !known.session.title.trim().is_empty()
            {
                session.title.clone_from(&known.session.title);
            } else if !session.title.trim().is_empty()
                && let Some(known) = self.conversations.get_mut(&session.id)
                && known.session.title.trim().is_empty()
            {
                known.session.title.clone_from(&session.title);
            }
            if let Some(existing) = self
                .catalog
                .history
                .iter_mut()
                .find(|entry| entry.id == session.id)
            {
                if existing.title.trim().is_empty() && !session.title.trim().is_empty() {
                    existing.title = session.title;
                }
                if existing.updated_at.is_none() && session.updated_at.is_some() {
                    existing.updated_at = session.updated_at;
                }
                continue;
            }
            if self.catalog.history.len() == MAX_HISTORY {
                break;
            }
            self.catalog.history.push(session);
        }
        self.catalog.history_cursor = cursor.filter(|_| self.catalog.history.len() < MAX_HISTORY);
    }

    pub(super) fn models_received(
        &mut self,
        request: u64,
        models: Vec<Model>,
        cursor: Option<String>,
    ) {
        if self.catalog.model_request != Some(request) {
            return;
        }
        self.catalog.model_request = None;
        if std::mem::take(&mut self.catalog.model_reset) {
            self.catalog.models.clear();
        }
        for model in models {
            if let Some(existing) = self
                .catalog
                .models
                .iter_mut()
                .find(|entry| entry.id == model.id)
            {
                *existing = model;
            } else {
                self.catalog.models.push(model);
            }
        }
        self.catalog.model_cursor = cursor;
        if self.backend == Backend::Codex
            && self.catalog.model_cursor.is_none()
            && !self.catalog.models.is_empty()
        {
            let fallback = self
                .catalog
                .models
                .iter()
                .find(|model| model.is_default)
                .or_else(|| self.catalog.models.first());
            let fallback_id = fallback.map(|model| model.id.clone());
            let fallback_effort = fallback.and_then(|model| model.default_effort.clone());
            for conv in self.conversations.values_mut() {
                let inherit_default_effort =
                    conv.model.is_none() || conv.model.as_deref() == self.default_model.as_deref();
                let candidate = conv.model.as_deref().or(self.default_model.as_deref());
                if let Some(matched) = self
                    .catalog
                    .models
                    .iter()
                    .find(|model| Some(model.id.as_str()) == candidate)
                {
                    conv.model = Some(matched.id.clone());
                    let effort_candidate = if inherit_default_effort {
                        conv.effort.as_deref().or(self.default_effort.as_deref())
                    } else {
                        conv.effort.as_deref()
                    };
                    conv.effort = effort_candidate
                        .filter(|effort| matched.efforts.iter().any(|item| item == effort))
                        .map(str::to_owned)
                        .or_else(|| matched.default_effort.clone());
                } else if let Some(id) = &fallback_id {
                    conv.model = Some(id.clone());
                    conv.effort.clone_from(&fallback_effort);
                }
            }
        }
        self.maybe_complete_pending_retry();
    }

    pub(super) fn skills_received(&mut self, request: u64, skills: Vec<SlashCommand>) {
        if self.catalog.skills_request != Some(request) {
            return;
        }
        self.catalog.skills_request = None;
        self.catalog.skills = skills;
    }

    pub(super) fn catalog_failed(&mut self, id: u64) {
        if self.catalog.history_request == Some(id) {
            self.catalog.history_request = None;
            self.catalog.history_reset = false;
        }
        if self.catalog.model_request == Some(id) {
            self.catalog.model_request = None;
            self.catalog.model_reset = false;
            self.maybe_complete_pending_retry();
        }
        if self.catalog.skills_request == Some(id) {
            self.catalog.skills_request = None;
        }
    }

    pub(super) fn catalog_reset_pending(&mut self) {
        self.catalog.model_reset = false;
        self.catalog.history_request = None;
        self.catalog.history_reset = false;
        self.catalog.model_request = None;
        self.catalog.skills_request = None;
    }

    pub(super) fn choose(&mut self, id: String) {
        self.auto_resume_request = None;
        // 1. 已加载会话：把任何进行中的非新建恢复降级为后台预热，然后立即切换（0ms）。
        if self.conversations.get(&id).is_some_and(|s| s.loaded) {
            if let Some(prev) = self.opening.take()
                && !prev.is_new
            {
                let prev_sid = self.selected.clone().unwrap_or_default();
                self.preload_requests.insert(prev.request, prev_sid);
            }
            self.select(id);
            return;
        }
        // 2. 该会话正在后台预热中：立即高亮 Tab 并把预热请求提升为当前 opening，避免重复 RPC。
        if let Some(req_id) = self
            .preload_requests
            .iter()
            .find_map(|(&req, sid)| (sid == &id).then_some(req))
        {
            self.preload_requests.remove(&req_id);
            if let Some(prev) = self.opening.take()
                && !prev.is_new
            {
                let prev_sid = self.selected.clone().unwrap_or_default();
                self.preload_requests.insert(prev.request, prev_sid);
            }
            if self.conversations.contains_key(&id) {
                self.selected = Some(id);
            }
            self.opening = Some(Opening {
                request: req_id,
                send: false,
                is_new: false,
            });
            return;
        }
        // 3. 若已有其他新建会话正在打开，不抢占它；若只是旧会话在恢复，则降级为后台预热并立即响应新点击。
        if let Some(prev) = self.opening {
            if prev.is_new {
                return;
            }
            let prev_sid = self.selected.clone().unwrap_or_default();
            self.opening = None;
            self.preload_requests.insert(prev.request, prev_sid);
        }
        if self.connection == Connection::Ready
            && let Some(request) = self.submit(Command::Resume(id.clone()))
        {
            if self.conversations.contains_key(&id) {
                self.selected = Some(id);
            }
            self.opening = Some(Opening {
                request,
                send: false,
                is_new: false,
            });
        }
    }

    /// 在当前激活会话打开后，静默预热最多 `MAX_INACTIVE_LOADED` 个未加载的历史会话标签，
    /// 使首次启动后点击同后端的其他标签能够秒开（不抢占焦点、不超出 LRU 预算）。
    pub(super) fn prewarm_unloaded_tabs(&mut self) {
        if self.connection != Connection::Ready {
            return;
        }
        let loaded_inactive = self
            .conversations
            .iter()
            .filter(|(id, c)| c.loaded && self.selected.as_deref() != Some(id.as_str()))
            .count();
        let in_flight = self.preload_requests.len();
        let budget = memory::MAX_INACTIVE_LOADED.saturating_sub(loaded_inactive + in_flight);
        if budget == 0 {
            return;
        }
        let mut candidates: Vec<(u64, String)> = self
            .conversations
            .iter()
            .filter(|(id, c)| {
                !c.loaded
                    && !id.is_empty()
                    && !id.starts_with("__pending__:")
                    && self.selected.as_deref() != Some(id.as_str())
                    && !self.preload_requests.values().any(|s| s == *id)
            })
            .map(|(id, c)| (c.order, id.clone()))
            .collect();
        // 按标签顺序倒序（优先预热用户最近打开的标签）。
        candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        for (_, id) in candidates.into_iter().take(budget) {
            if let Some(request) = self.submit(Command::Resume(id.clone())) {
                self.preload_requests.insert(request, id);
            }
        }
    }

    pub(super) fn choose_model(&mut self, id: String) {
        let already_selected = self.model().is_some_and(|model| model.id == id);
        let effort = if already_selected {
            self.effort().map(str::to_owned)
        } else {
            self.models()
                .iter()
                .find(|m| m.id == id)
                .and_then(|m| m.default_effort.clone())
        };
        if let Some(session) = self.current_mut() {
            session.model = Some(id.clone());
            session.effort.clone_from(&effort);
            session.pending_restore.model = None;
            session.pending_restore.effort = None;
            session.pending_restore.awaiting_model = None;
            session.pending_restore.model_request = None;
            session.pending_restore.awaiting_effort = None;
            session.pending_restore.effort_request = None;
        }
        if let Some(session_id) = self.selected.clone() {
            let model_for_session = id.clone();
            let effort_for_session = effort.clone();
            self.update_session_preferences(&session_id, |prefs| {
                prefs.model = Some(model_for_session);
                prefs.effort = effort_for_session;
            });
        }
        self.default_model = Some(id.clone());
        self.default_effort.clone_from(&effort);
        self.update_saved_preferences(|prefs| {
            prefs.model = Some(id.clone());
            if !already_selected || prefs.effort.is_none() {
                prefs.effort = effort;
            }
        });
        if self.backend != Backend::Codex
            && let Some(session) = self.selected.clone()
        {
            self.submit(Command::SetModel { session, model: id });
        }
        self.show_tab(Tab::Chat);
    }

    pub(super) fn choose_effort(&mut self, effort: String) {
        if let Some(session) = self.current_mut() {
            session.effort = Some(effort.clone());
            session.pending_restore.effort = None;
            session.pending_restore.awaiting_effort = None;
            session.pending_restore.effort_request = None;
        }
        if let Some(session_id) = self.selected.clone() {
            let effort_for_session = effort.clone();
            self.update_session_preferences(&session_id, |prefs| {
                prefs.effort = Some(effort_for_session);
            });
        }
        self.default_effort = Some(effort.clone());
        self.update_saved_preferences(|prefs| {
            prefs.effort = Some(effort.clone());
        });
        if self.backend != Backend::Codex
            && let Some(session) = self.selected.clone()
        {
            self.submit(Command::SetEffort { session, effort });
        }
        self.show_tab(Tab::Chat);
    }

    pub(super) fn choose_mode(&mut self, mode: String) {
        if self.plan_only {
            return;
        }
        if let Some(session) = self.current_mut() {
            session.mode = Some(mode.clone());
            session.pending_restore.mode = None;
            session.pending_restore.awaiting_mode = None;
            session.pending_restore.mode_request = None;
        }
        if let Some(session_id) = self.selected.clone() {
            let mode_for_session = mode.clone();
            self.update_session_preferences(&session_id, |prefs| {
                prefs.mode = Some(mode_for_session);
            });
        }
        self.update_saved_preferences(|prefs| {
            prefs.mode = Some(mode.clone());
        });
        if let Some(session) = self.selected.clone() {
            self.submit(Command::SetMode { session, mode });
        }
    }

    pub(super) fn seed_title(&mut self, id: &str, prompt: &str) {
        let state = self
            .title_states
            .entry(id.to_owned())
            .or_insert_with(|| title::ThreadTitle::new_default(""));
        if state.apply_placeholder(prompt) {
            let display = state.display_title.clone();
            if let Some(session) = self.conversations.get_mut(id) {
                session.session.title.clone_from(&display);
            }
            if let Some(entry) = self.catalog.history.iter_mut().find(|entry| entry.id == id) {
                entry.title = display;
            }
        }
    }

    pub(super) fn title_received(&mut self, id: &str, title: Option<String>) {
        let Some(raw) = title.filter(|title| !title.trim().is_empty()) else {
            return;
        };
        let state = self
            .title_states
            .entry(id.to_owned())
            .or_insert_with(|| title::ThreadTitle::new_default(""));
        let applied = state.apply_native(&raw, self.title_settings.mode);
        let display = state.display_title.clone();
        let expected_rev = state.revision;
        let can_convert = state.source != title::TitleSource::User;
        if applied {
            if let Some(session) = self.conversations.get_mut(id) {
                session.session.title.clone_from(&display);
            }
            if let Some(entry) = self.catalog.history.iter_mut().find(|entry| entry.id == id) {
                entry.title = display;
            }
        }
        if can_convert
            && self.title_settings.mode == title::TitleGenerationMode::SmartNormalize
            && !title::title_matches_language(&raw, self.title_settings.language)
            && self
                .title_tasks
                .try_start(id, expected_rev, self.title_settings.revision)
        {
            let prompt = title::convert_title_prompt(&raw, self.title_settings.language);
            self.pending_title_jobs.push((
                id.to_owned(),
                expected_rev,
                self.title_settings.revision,
                prompt,
            ));
        }
    }

    pub(crate) fn apply_title_job_result(&mut self, result: title::TitleJobResult) -> bool {
        self.title_tasks.finish(
            &result.thread_id,
            result.expected_revision,
            result.settings_revision,
        );
        let Some(output) = result.output else {
            return false;
        };
        let Some(state) = self.title_states.get_mut(&result.thread_id) else {
            return false;
        };
        if !state.apply_generated(&output, result.expected_revision, result.explicit_regenerate) {
            return false;
        }
        let display = state.display_title.clone();
        if let Some(session) = self.conversations.get_mut(&result.thread_id) {
            session.session.title.clone_from(&display);
        }
        if let Some(entry) = self
            .catalog
            .history
            .iter_mut()
            .find(|entry| entry.id == result.thread_id)
        {
            entry.title = display;
        }
        true
    }

    /// Applies an explicit user manual rename with highest priority and cancels any
    /// in-flight automatic title generation task for `id`.
    pub(super) fn apply_user_title(&mut self, id: &str, raw_title: &str) -> Option<String> {
        let state = self
            .title_states
            .entry(id.to_owned())
            .or_insert_with(|| title::ThreadTitle::new_default(""));
        if !state.apply_user_rename(raw_title) {
            return None;
        }
        self.title_tasks.cancel(id);
        let display = state.display_title.clone();
        if let Some(session) = self.conversations.get_mut(id) {
            session.session.title.clone_from(&display);
        }
        if let Some(entry) = self.catalog.history.iter_mut().find(|entry| entry.id == id) {
            entry.title.clone_from(&display);
        }
        Some(display)
    }

    /// Restores the saved provider native title as an explicit user choice.
    #[allow(dead_code)]
    pub(crate) fn restore_provider_title(&mut self, id: &str) -> bool {
        let Some(state) = self.title_states.get_mut(id) else {
            return false;
        };
        if !state.restore_provider_title() {
            return false;
        }
        self.title_tasks.cancel(id);
        let display = state.display_title.clone();
        if let Some(session) = self.conversations.get_mut(id) {
            session.session.title.clone_from(&display);
        }
        if let Some(entry) = self.catalog.history.iter_mut().find(|entry| entry.id == id) {
            entry.title = display;
        }
        true
    }

    pub(super) fn remember_session(&mut self, session: &Session) {
        if let Some(i) = self
            .catalog
            .history
            .iter()
            .position(|entry| entry.id == session.id)
        {
            if session.title.is_empty() {
                return;
            }
            self.catalog.history.remove(i);
        }
        self.catalog.history.insert(0, session.clone());
        self.catalog.history.truncate(MAX_HISTORY);
    }

    pub(super) fn select(&mut self, id: String) {
        if self.selected.as_ref() != Some(&id) {
            let had_selection = self.selected.is_some();
            if let Some(old) = self.selected.take()
                && let Some(session) = self.conversations.get_mut(&old)
            {
                session.flush_stream();
                session.transcript.reset_follow_state();
                session.transcript.clear_layouts();
                session.draft = std::mem::replace(&mut self.field, TextField::multiline());
                session.attachments = std::mem::take(&mut self.attachments);
                session.images = std::mem::take(&mut self.images);
            }
            if let Some(session) = self.conversations.get_mut(&id) {
                // The first submitted prompt starts in the unattached composer.
                if had_selection || self.field.text().is_empty() {
                    std::mem::swap(&mut self.field, &mut session.draft);
                }
                if had_selection || !session.images.is_empty() {
                    self.images = std::mem::take(&mut session.images);
                }
                if had_selection || !session.attachments.is_empty() {
                    self.attachments = std::mem::take(&mut session.attachments);
                }
            }
            self.selected = Some(id.clone());
            self.touch_conversation(&id);
            self.limit_transcripts();
        }
        self.show_tab(Tab::Chat);
    }

    pub(super) fn show_tab(&mut self, tab: Tab) {
        if tab == Tab::Models && self.connection == Connection::Ready {
            self.refresh_models();
        }
        if tab != Tab::Chat {
            self.flush_all_streams();
            self.clear_render_caches();
        }
        if tab != Tab::History {
            self.clear_history_focus();
        }
        if tab == Tab::History && self.tab != Tab::History {
            if self.connection == Connection::Ready {
                self.refresh_history();
            }
            let root = self.root.clone();
            let standalone = self.standalone;
            for parked in self.parked_backends.values_mut() {
                if parked.connection == Connection::Ready
                    && parked.standalone == standalone
                    && match (&root, &parked.root) {
                        (Some(a), Some(b)) => a == b || winc_editor::same_folder(a, b),
                        _ => true,
                    }
                {
                    parked.refresh_history();
                }
            }
        }
        self.tab = tab;
        self.selection = None;
        self.completion = composer::Completion::default();
        self.scroll = 0.0;
        self.hide_all_scrollbars();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopening_models_refreshes_and_replaces_stale_catalog() {
        use std::{cell::RefCell, rc::Rc};
        struct Provider(Rc<RefCell<Vec<Command>>>);
        impl winc_agent::AgentProvider for Provider {
            fn submit(&mut self, command: Command) -> Result<u64, winc_agent::SubmitError> {
                let mut commands = self.0.borrow_mut();
                commands.push(command);
                Ok(commands.len() as u64)
            }
            fn drain(&mut self) -> Vec<Event> {
                Vec::new()
            }
        }
        let model = |id: &str, name: &str| Model {
            id: id.into(),
            name: name.into(),
            efforts: vec![],
            default_effort: None,
            is_default: false,
        };
        let commands = Rc::new(RefCell::new(Vec::new()));
        let mut panel = Panel::new();
        panel.provider = Some(Box::new(Provider(Rc::clone(&commands))));
        panel.connection = Connection::Ready;
        panel.catalog.models = vec![model("retired", "Old"), model("current", "Old name")];
        panel.catalog.model_cursor = Some("stale-page".into());
        panel.show_tab(Tab::Models);
        panel.show_tab(Tab::Models);
        assert_eq!(commands.borrow().len(), 1);
        assert!(matches!(commands.borrow()[0], Command::Models(None)));
        assert_eq!(panel.models().len(), 2);
        assert!(panel.catalog_ready());
        panel.models_received(999, vec![], None);
        assert_eq!(panel.models().len(), 2);
        panel.models_received(
            1,
            vec![model("current", "Updated"), model("latest", "Latest")],
            Some("page2".into()),
        );
        assert_eq!(
            panel
                .models()
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["current", "latest"]
        );
        assert_eq!(panel.models()[0].name, "Updated");
        panel.next_page();
        assert!(
            matches!(&commands.borrow()[1], Command::Models(Some(cursor)) if cursor == "page2")
        );
        panel.models_received(2, vec![model("another", "Another")], None);
        assert_eq!(panel.models().len(), 3);
        panel.show_tab(Tab::Chat);
        panel.show_tab(Tab::Models);
        panel.catalog_failed(3);
        assert_eq!(panel.models().len(), 3);
        panel.show_tab(Tab::Models);
        assert_eq!(commands.borrow().len(), 4);
    }

    fn session(id: &str) -> Session {
        Session {
            id: id.into(),
            cwd: PathBuf::from("/project"),
            title: String::new(),
            model: None,
            effort: None,
            updated_at: None,
        }
    }

    #[test]
    fn sessions_keep_independent_drafts_and_late_acknowledgements() {
        let mut panel = Panel::new();
        for id in ["first", "second"] {
            panel
                .conversations
                .insert(id.into(), Conversation::new(session(id)));
        }
        panel.select("first".into());
        panel.field.set_text("first prompt");
        panel.current_mut().unwrap().send_request = Some(Submission {
            queued: false,
            id: 9,
            steer: false,
            text: "first prompt".into(),
            attachments: Vec::new(),
            images: Vec::new(),
        });
        panel.select("second".into());
        panel.field.set_text("second draft");
        let key = TurnKey {
            session: "first".into(),
            turn: "turn".into(),
        };
        panel.event(Event::TurnStarted(None, key.clone()));
        panel.event(Event::TurnEnded(key.clone(), TurnStatus::Completed));
        panel.event(Event::TurnStarted(Some(9), key));
        assert_eq!(panel.field.text(), "second draft");
        panel.select("first".into());
        assert!(panel.field.text().is_empty());
        assert_eq!(panel.current().unwrap().status, Some(TurnStatus::Completed));
        assert!(!panel.busy());
    }

    #[test]
    fn catalog_default_comes_from_the_server() {
        let mut panel = Panel::new();
        panel.catalog.models = vec![Model {
            id: "available".into(),
            name: String::new(),
            efforts: vec!["medium".into()],
            default_effort: Some("medium".into()),
            is_default: true,
        }];
        panel.default_model = Some("unavailable".into());
        assert_eq!(panel.model().unwrap().id, "available");
        assert_eq!(panel.effort(), Some("medium"));
    }
}
