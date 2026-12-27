//! Horizontal workspace tabs at the top of the Agent panel.

use super::*;
use crate::app::agent::{Hit, WorktreeAgentState};

const TAB_GAP: f32 = 4.0;
const TAB_PAD: f32 = 8.0;
const STATUS_W: f32 = 20.0;
/// 标签右端关闭按钮占的宽度，含它与文字之间的间距。
const CLOSE_W: f32 = 18.0;
/// 关闭按钮的边长。
const CLOSE_BUTTON: f32 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabStatus {
    Waiting,
    Failed,
    Running,
    Completed,
    None,
}

fn tab_status(waiting: bool, failed: bool, running: bool, completed: bool) -> TabStatus {
    if waiting {
        TabStatus::Waiting
    } else if failed {
        TabStatus::Failed
    } else if running {
        TabStatus::Running
    } else if completed {
        TabStatus::Completed
    } else {
        TabStatus::None
    }
}

/// Draws one closable session tab per open conversation in the active worktree
/// across all backends (active + parked). Tab labels show the session title
/// (ellipsized to a maximum width), followed immediately by a `+` button that
/// opens the client picker.
pub(super) fn draw_session_tabs(
    app: &App,
    frame: &mut Frame<'_>,
    panel: &mut Panel,
    area: Rect,
) -> Option<Rect> {
    const MAX_SESSION_TAB_W: f32 = 220.0;
    const MIN_SESSION_TAB_W: f32 = 72.0;
    const ICON_W: f32 = 20.0;

    if area.w <= BUTTON_SMALL || area.h <= 0.0 {
        return None;
    }

    let p = &*app.palette;
    let items = panel.session_tabs();
    let plus_reserve = BUTTON_SMALL * 2.0 + TAB_GAP * 2.0;
    let tabs_budget = (area.w - plus_reserve).max(0.0);
    let gaps = TAB_GAP * items.len().saturating_sub(1) as f32;
    let equal = if items.is_empty() {
        0.0
    } else {
        ((tabs_budget - gaps) / items.len() as f32).max(0.0)
    };
    let mut x = area.x;
    let (mx, my) = app.mouse();
    let hover_enabled = app.cursor_inside();
    let tab_y = area.y + (area.h - BUTTON_SMALL).max(0.0) / 2.0;
    let tab_h = BUTTON_SMALL.min(area.h);

    for item in items {
        let unread =
            panel.unread_session_tab(item.backend, &item.id, item.completed_at, item.active);
        let status = tab_status(item.waiting, item.failed, item.running, unread);
        let status_w = if status == TabStatus::None { 0.0 } else { 16.0 };
        let label = item.title.as_str();
        let desired = (frame.measure_compat(AgentFont::Ui, app.fonts.ui_small, label)
            + ICON_W
            + CLOSE_W
            + status_w
            + 2.0 * TAB_PAD
            + 4.0)
            .clamp(MIN_SESSION_TAB_W, MAX_SESSION_TAB_W);
        let max_here = (area.right() - plus_reserve - x).max(0.0);
        let width = desired.min(equal.max(MIN_SESSION_TAB_W)).min(max_here);
        if width < ICON_W + CLOSE_W + status_w + 2.0 * TAB_PAD {
            break;
        }
        let tab = Rect::new(x, tab_y, width, tab_h);
        let hovered = hover_enabled && tab.contains(mx, my);
        workspace::top_bar::draw_tab_fill(frame, p, tab, item.active, hovered, area);
        let underline = if item.active {
            Some(p.accent)
        } else {
            match status {
                TabStatus::Waiting => Some(p.warning),
                TabStatus::Failed => Some(p.error),
                _ => None,
            }
        };
        if let Some(color) = underline {
            frame.rect_clipped(
                Rect::new(
                    tab.x + TAB_PAD,
                    tab.bottom() - 2.0,
                    (tab.w - 2.0 * TAB_PAD).max(0.0),
                    2.0,
                ),
                1.0,
                color,
                area,
            );
        }

        let icon_color = if item.active || hovered {
            p.text
        } else {
            p.text_muted
        };
        let (icx, icy) = (tab.x + TAB_PAD + 6.0, center(tab).1);
        crate::ui_kit::draw_client_icon(
            frame,
            item.backend.key(),
            (icx, icy),
            13.0,
            icon_color,
            tab,
        );
        let status_center = (tab.right() - TAB_PAD - CLOSE_W - status_w / 2.0, icy);
        match status {
            TabStatus::Waiting | TabStatus::Failed => {
                let color = if status == TabStatus::Waiting {
                    p.warning
                } else {
                    p.error
                };
                frame.rect_clipped(
                    Rect::new(status_center.0 - 3.0, icy - 3.0, 6.0, 6.0),
                    3.0,
                    color,
                    tab,
                );
            }
            TabStatus::Running => icons::spinner(
                frame,
                status_center,
                4.5,
                icons::spin_turn() * 0.5,
                p.accent,
                tab,
            ),
            TabStatus::Completed => icons::check(frame, status_center, 11.0, p.git_added, tab),
            TabStatus::None => {}
        }

        let text = Rect::new(
            tab.x + ICON_W + TAB_PAD,
            tab.y,
            (tab.right() - CLOSE_W - status_w - TAB_PAD - tab.x - ICON_W - TAB_PAD).max(0.0),
            tab.h,
        );
        let label = ellipsize(frame, label, app.fonts.ui_small, text.w);
        ui_text_small(frame, app, text.x, text, &label, icon_color, area);

        let close = Rect::new(
            tab.right() - 4.0 - CLOSE_BUTTON,
            tab.y + (tab.h - CLOSE_BUTTON) / 2.0,
            CLOSE_BUTTON,
            CLOSE_BUTTON,
        )
        .intersect(tab);
        let close_hovered = hover_enabled && close.contains(mx, my);
        if close_hovered {
            frame.rect_clipped(close, close.h / 2.0, p.hover, area);
        }
        let close_color = if close_hovered {
            p.text
        } else if item.active || hovered {
            p.text_muted
        } else {
            p.text_dim
        };
        icons::close(frame, center(close), 6.0, close_color, area);

        panel
            .hits
            .push((close, Hit::CloseSession(item.backend, item.id.clone())));
        panel
            .hits
            .push((tab, Hit::SessionTab(item.backend, item.id)));
        x = tab.right() + TAB_GAP;
    }

    let plus = Rect::new(
        x.min(area.right() - BUTTON_SMALL * 2.0 - TAB_GAP),
        tab_y,
        BUTTON_SMALL,
        tab_h,
    );
    let plus_hovered = hover_enabled && plus.contains(mx, my);
    draw_button(frame, p, plus, area, plus_hovered, panel.client_picker_open);
    let plus_color = if plus_hovered || panel.client_picker_open {
        p.accent
    } else {
        p.text_muted
    };
    icons::plus(frame, center(plus), 9.0, plus_color, plus);
    panel.hits.push((plus, Hit::ToggleClientPicker));

    let history = Rect::new(
        (plus.right() + TAB_GAP).min(area.right() - BUTTON_SMALL),
        tab_y,
        BUTTON_SMALL,
        tab_h,
    );
    let history_active = panel.tab == Tab::History;
    let history_hovered = hover_enabled && history.contains(mx, my);
    draw_button(frame, p, history, area, history_hovered, history_active);
    let history_color = if history_hovered || history_active {
        p.accent
    } else {
        p.text_muted
    };
    icons::history(frame, center(history), history_color, history);
    panel.hits.push((history, Hit::Show(Tab::History)));
    Some(plus)
}

/// Draws one closable tab per open workspace (the current folder plus the
/// worktrees switched to in this window). The icon summarizes the parked Agent
/// state, while the active tab is distinguished by both a fill and an accent
/// underline.
pub(super) fn draw_workspace_tabs(
    app: &App,
    frame: &mut Frame<'_>,
    panel: &mut Panel,
    area: Rect,
) -> Option<Rect> {
    let items = app.workspace_tabs();
    if area.w <= 24.0 || area.h <= 0.0 {
        return None;
    }

    let p = &*app.palette;
    let can_manage = panel.has_git_worktree_control() && app.agent_matches_workspace(panel);
    let manage = can_manage.then(|| {
        Rect::new(
            area.right() - BUTTON_SMALL,
            area.y,
            BUTTON_SMALL,
            BUTTON_SMALL.min(area.h),
        )
    });
    let tabs_w = area.w - manage.map_or(0.0, |_| BUTTON_SMALL + TAB_GAP);
    let gaps = TAB_GAP * items.len().saturating_sub(1) as f32;
    let equal = if items.is_empty() {
        0.0
    } else {
        ((tabs_w - gaps) / items.len() as f32).max(0.0)
    };
    let mut x = area.x;
    let (mx, my) = app.mouse();
    let hover_enabled = app.cursor_inside();

    for item in items {
        let marked;
        let label = if app.experiment_index(&item.path).is_some() {
            marked = format!("⑂ {}", item.label);
            &marked
        } else {
            item.label.as_str()
        };
        let desired = (frame.measure_compat(AgentFont::Ui, app.fonts.ui_small, label)
            + STATUS_W
            + CLOSE_W
            + 2.0 * TAB_PAD
            + 4.0)
            .clamp(56.0, 176.0);
        let width = desired.min(equal).min(area.right() - x);
        if width < 40.0 {
            break;
        }
        let tab = Rect::new(
            x,
            area.y + (area.h - BUTTON_SMALL).max(0.0) / 2.0,
            width,
            BUTTON_SMALL.min(area.h),
        );
        let hovered = hover_enabled && tab.contains(mx, my);
        workspace::top_bar::draw_tab_fill(frame, p, tab, item.current, hovered, area);
        if item.current {
            frame.rect_clipped(
                Rect::new(
                    tab.x + TAB_PAD,
                    tab.bottom() - 2.0,
                    (tab.w - 2.0 * TAB_PAD).max(0.0),
                    2.0,
                ),
                1.0,
                p.accent,
                area,
            );
        }

        let (cx, cy) = (tab.x + TAB_PAD + 5.0, center(tab).1);
        draw_state(app, frame, item.agent_state, (cx, cy), tab);
        let text = Rect::new(
            tab.x + STATUS_W + TAB_PAD,
            tab.y,
            (tab.right() - CLOSE_W - TAB_PAD - tab.x - STATUS_W - TAB_PAD).max(0.0),
            tab.h,
        );
        let label = ellipsize(frame, label, app.fonts.ui_small, text.w);
        let color = if item.current || hovered {
            p.text
        } else {
            p.text_muted
        };
        ui_text_small(frame, app, text.x, text, &label, color, area);

        let close = Rect::new(
            tab.right() - 4.0 - CLOSE_BUTTON,
            tab.y + (tab.h - CLOSE_BUTTON) / 2.0,
            CLOSE_BUTTON,
            CLOSE_BUTTON,
        )
        .intersect(tab);
        let close_hovered = hover_enabled && close.contains(mx, my);
        if close_hovered {
            frame.rect_clipped(close, close.h / 2.0, p.hover, area);
        }
        let close_color = if close_hovered {
            p.text
        } else if item.current || hovered {
            p.text_muted
        } else {
            p.text_dim
        };
        icons::close(frame, center(close), 6.0, close_color, area);

        // 关闭按钮的命中排在标签前面：点在「×」上时先关掉，而不是切换。
        panel
            .hits
            .push((close, Hit::CloseWorkspace(item.path.clone())));
        panel.hits.push((tab, Hit::WorkspaceTab(item.path.clone())));
        x = tab.right() + TAB_GAP;
    }
    if let Some(manage) = manage {
        let hovered = hover_enabled && manage.contains(mx, my);
        draw_button(frame, p, manage, area, hovered, panel.worktree_open);
        if panel.worktree_creating {
            icons::spinner(
                frame,
                center(manage),
                4.5,
                icons::spin_turn() * RUNNING_SPIN_SCALE,
                p.accent,
                manage,
            );
        } else {
            let color = if hovered || panel.worktree_open {
                p.accent
            } else {
                p.text_muted
            };
            icons::branch_small(frame, center(manage), color, manage);
        }
        if can_manage && !panel.worktree_creating {
            panel.hits.push((manage, Hit::ToggleWorktrees));
        }
    }
    manage
}

fn draw_state(
    app: &App,
    frame: &mut Frame<'_>,
    state: WorktreeAgentState,
    center: (f32, f32),
    clip: Rect,
) {
    let p = &*app.palette;
    match state {
        WorktreeAgentState::Idle | WorktreeAgentState::Running => {
            let color = if state == WorktreeAgentState::Running {
                p.accent
            } else {
                p.text_dim
            };
            frame.rect_clipped_compat(
                Rect::new(center.0 - 2.5, center.1 - 2.5, 5.0, 5.0),
                color,
                2.5,
                clip,
            );
        }
        WorktreeAgentState::Waiting => icons::warning(frame, center, p.warning, clip),
        WorktreeAgentState::Completed => icons::done(frame, center, p.accent, clip),
        WorktreeAgentState::Failed => icons::error(frame, center, p.error, clip),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_tab_status_priority() {
        for bits in 0..16 {
            let waiting = bits & 8 != 0;
            let failed = bits & 4 != 0;
            let running = bits & 2 != 0;
            let completed = bits & 1 != 0;
            let expected = [
                (waiting, TabStatus::Waiting),
                (failed, TabStatus::Failed),
                (running, TabStatus::Running),
                (completed, TabStatus::Completed),
                (true, TabStatus::None),
            ]
            .into_iter()
            .find(|(enabled, _)| *enabled)
            .unwrap()
            .1;
            assert_eq!(tab_status(waiting, failed, running, completed), expected);
        }
    }
}
