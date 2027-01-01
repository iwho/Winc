use super::*;

const DIVIDER: f32 = 1.0;

#[derive(Default)]
pub(crate) struct Split {
    pub(crate) open: bool,
    pub(crate) focus_right: bool,
    pub(crate) peer: Option<Box<Panel>>,
}

impl App {
    pub(crate) fn agent_split_rects(&self) -> Option<(Rect, Rect, Rect)> {
        let body = self.agent_rects().body;
        let top = self.layout.top_bar.bottom().max(body.y);
        if !self.agent_split.open || body.w <= DIVIDER || body.bottom() <= top {
            return None;
        }
        let half = ((body.w - DIVIDER) / 2.0).floor();
        let height = body.bottom() - top;
        let left = Rect::new(body.x, top, half, height);
        let divider = Rect::new(left.right(), top, DIVIDER, height);
        let right = Rect::new(divider.right(), top, body.right() - divider.right(), height);
        Some((left, divider, right))
    }

    pub(crate) fn over_agent_peer(&self, x: f32, y: f32) -> bool {
        self.agent_split_rects().is_some_and(|(left, _, right)| {
            let peer = if self.agent_split.focus_right {
                left
            } else {
                right
            };
            peer.contains(x, y)
        })
    }

    pub(crate) fn agent_panel_at(&self, x: f32, y: f32) -> Option<&Panel> {
        if self.over_agent_peer(x, y) {
            self.agent_split.peer.as_deref()
        } else {
            self.agent.as_deref()
        }
    }

    // Commands and field editing use the focused panel in App::agent.
    pub(super) fn swap_agent_panes(&mut self) {
        if let (Some(active), Some(peer)) = (&mut self.agent, &mut self.agent_split.peer) {
            peer.rects = active.rects;
            peer.width = active.width;
            peer.maximized = active.maximized;
            peer.review_guard_previous_all_locked = active.review_guard_previous_all_locked.take();
            peer.review_guard_unlocked = active.review_guard_unlocked;
            std::mem::swap(&mut self.agent, &mut self.agent_split.peer);
            self.agent_split.focus_right = !self.agent_split.focus_right;
        }
    }

    pub(super) fn with_agent_peer<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> Option<T> {
        if self.agent_split.peer.is_none() || self.agent.is_none() {
            return None;
        }
        self.swap_agent_panes();
        let result = run(self);
        self.swap_agent_panes();
        Some(result)
    }

    pub(super) fn focus_primary_agent(&mut self) {
        if self.agent_split.focus_right {
            self.swap_agent_panes();
        }
    }

    pub(super) fn ensure_agent_peer(&mut self) {
        let active = self
            .agent
            .as_ref()
            .filter(|panel| self.agent_split.open && panel.shown);
        let Some(active) = active else {
            if let Some(peer) = &mut self.agent_split.peer {
                peer.shown = false;
            }
            return;
        };
        let peer = self.agent_split.peer.get_or_insert_with(|| {
            let mut peer = Box::new(Panel::new());
            peer.backend = active.backend;
            peer.plan_only = true;
            peer.permissions = active.permissions;
            peer.apply_saved_preferences(&self.state);
            peer
        });
        peer.shown = true;
        if peer.provider.is_none() {
            self.with_agent_peer(Self::connect_agent);
        }
    }

    pub(super) fn toggle_agent_split(&mut self) {
        self.agent_split.open = !self.agent_split.open;
        if self.agent_split.open {
            self.ensure_agent_peer();
        } else {
            self.focus_primary_agent();
            if let Some(peer) = &mut self.agent_split.peer {
                peer.shown = false;
                peer.permissions_open = false;
                peer.worktree_open = false;
                peer.cancel_workspace_prompt();
                peer.hide_all_scrollbars();
                peer.flush_all_streams();
                peer.clear_render_caches();
                if !peer.any_active() && peer.backend == Backend::Codex && peer.follow_up.is_none()
                {
                    peer.provider = None;
                    peer.provider_skip_permissions = None;
                }
            }
            self.ime.field_preedit.clear();
        }
        self.relayout();
        self.request_redraw();
    }

    pub(in crate::app) fn focus_agent_pane_at(&mut self, x: f32, y: f32) {
        if self.over_agent_peer(x, y)
            && let (Some(active), Some(peer)) = (&mut self.agent, &mut self.agent_split.peer)
        {
            active.permissions_open = false;
            active.cancel_workspace_prompt();
            let caption_bottom = self.layout.top_bar.bottom();
            peer.hits.extend(
                active
                    .hits
                    .extract_if(.., |(rect, _)| rect.y < caption_bottom),
            );
            self.swap_agent_panes();
            self.ime.field_preedit.clear();
            self.focus = Focus::Agent;
            self.reset_blink();
            self.request_redraw();
        }
    }
}

impl WorktreeAgentState {
    pub(super) fn combine(self, peer: Option<&Panel>) -> Self {
        match (self, peer.map_or(Self::Idle, Panel::workspace_state)) {
            (Self::Waiting, _) | (_, Self::Waiting) => Self::Waiting,
            (Self::Running, _) | (_, Self::Running) => Self::Running,
            (Self::Idle, other) => other,
            (state, _) => state,
        }
    }
}
