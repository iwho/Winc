//! 左侧导航栏行状态、几何计算与单行渲染辅助。

use super::*;

/// 左侧导航栏 Bot 卡片与收起态头像的聚合主状态（按展示优先级排序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::draw) enum BotNavStatus {
    Waiting,
    Failed,
    Running,
    Completed,
}

/// 聚合某个 Bot 的所有会话状态与未读完成状态，按 `waiting > failed > running > completed` 返回主状态。
pub(in crate::draw) fn bot_nav_status(
    bot_id: &str,
    sessions: &[ShellAgentSession],
    unread_bots: &BTreeSet<&str>,
) -> Option<BotNavStatus> {
    let mut waiting = false;
    let mut failed = false;
    let mut running = false;
    for s in sessions {
        if s.bot_id.as_deref() != Some(bot_id) {
            continue;
        }
        waiting |= s.waiting;
        failed |= s.failed;
        running |= s.running;
    }
    if waiting {
        Some(BotNavStatus::Waiting)
    } else if failed {
        Some(BotNavStatus::Failed)
    } else if running {
        Some(BotNavStatus::Running)
    } else if unread_bots.contains(bot_id) {
        Some(BotNavStatus::Completed)
    } else {
        None
    }
}

/// Worktree header status uses the same priority as Bot navigation status.
pub(in crate::draw) fn worktree_header_status(
    sessions: &[&ShellAgentSession],
    fallback_running: bool,
    completed: bool,
) -> Option<BotNavStatus> {
    if sessions.iter().any(|session| session.waiting) {
        Some(BotNavStatus::Waiting)
    } else if sessions.iter().any(|session| session.failed) {
        Some(BotNavStatus::Failed)
    } else if fallback_running || sessions.iter().any(|session| session.running) {
        Some(BotNavStatus::Running)
    } else if completed {
        Some(BotNavStatus::Completed)
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
pub(in crate::draw) fn draw_thread_row(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    out: &mut DrawOutput,
    list: Rect,
    srow: Rect,
    s: &ShellAgentSession,
    is_active_s: bool,
) {
    if srow.bottom() >= list.y && srow.y <= list.bottom() {
        let shover = srow.contains(state.hover.0, state.hover.1);
        if is_active_s || shover {
            frame.rect_clipped(srow, RADIUS_ROW, p.hover, list);
        }
        if s.waiting {
            frame.rect_clipped(
                Rect::new(srow.x + 6.0, srow.y + 9.0, 6.0, 6.0),
                3.0,
                p.warning,
                list,
            );
        } else if s.running {
            frame.rect_clipped(
                Rect::new(srow.x + 6.0, srow.y + 9.0, 6.0, 6.0),
                3.0,
                p.accent,
                list,
            );
        } else if s.failed {
            frame.rect_clipped(
                Rect::new(srow.x + 6.0, srow.y + 9.0, 6.0, 6.0),
                3.0,
                p.error,
                list,
            );
        } else {
            let viewed = if s.bot_id.is_some() {
                state.viewed_bot_completions
            } else {
                state.viewed_completions
            };
            let seen = viewed.get(&(s.backend_key.to_owned(), s.id.clone()));
            let unread = s
                .completed_at
                .is_some_and(|done| seen.is_none_or(|seen| *seen < done));
            icons::check(
                frame,
                (srow.x + 9.0, srow.y + 12.0),
                8.5,
                if unread { p.git_added } else { p.text_dim },
                list,
            );
        }
        draw_client_icon(
            frame,
            s.backend_key,
            (srow.x + 28.0, srow.y + 12.0),
            13.0,
            if is_active_s { p.text } else { p.text_muted },
            list,
        );
        let show_close = shover || is_active_s;
        let right_pad = if show_close { 24.0 } else { 8.0 };
        let stitle = ellipsize(
            frame,
            &s.title,
            fonts.ui_small,
            (srow.w - right_pad - 42.0).max(16.0),
        );
        frame.text(
            Font::ui(fonts.ui_small),
            (srow.x + 41.0, fonts.ui_baseline(srow, fonts.ui_small)),
            &stitle,
            if is_active_s { p.text } else { p.text_muted },
            list,
        );
        push_hit(
            out,
            srow,
            list,
            HitTarget::SelectAgentSession {
                worktree: s.worktree.clone(),
                backend_key: s.backend_key.to_owned(),
                session_id: s.id.clone(),
            },
        );
        if show_close {
            let close_rect = Rect::new(srow.right() - 20.0, srow.y + 3.0, 18.0, 18.0);
            draw_tiny_icon(frame, p, close_rect, state.hover, list, |f, c, col, cl| {
                icons::close(f, c, 7.5, col, cl);
            });
            push_hit(
                out,
                close_rect,
                list,
                HitTarget::CloseAgentSession {
                    worktree: s.worktree.clone(),
                    backend_key: s.backend_key.to_owned(),
                    session_id: s.id.clone(),
                },
            );
        }
    }
}

pub(in crate::draw) struct NavTopGeometry {
    pub(in crate::draw) header: Rect,
    pub(in crate::draw) brand: Option<Rect>,
    pub(in crate::draw) inbox: Rect,
    pub(in crate::draw) badge: Option<Rect>,
    pub(in crate::draw) search: Option<Rect>,
    pub(in crate::draw) clear: Option<Rect>,
    pub(in crate::draw) list: Rect,
}

pub(in crate::draw) const NAV_INBOX_BADGE_OFFSET_X: f32 = 22.0;
pub(in crate::draw) const NAV_INBOX_BADGE_HEIGHT: f32 = 16.0;
pub(in crate::draw) const NAV_INBOX_BADGE_PAD_RIGHT: f32 = 4.0;
pub(in crate::draw) const NAV_BRAND_LOGO_SIZE: f32 = 18.0;

pub(in crate::draw) fn nav_top_geometry(
    nav: Rect,
    clip: Rect,
    pad: f32,
    controls_left_inset: f32,
    badge_w: f32,
    show_search: bool,
    has_query: bool,
) -> NavTopGeometry {
    let header = Rect::new(nav.x, nav.y, nav.w, TOP_BAR.min(nav.h));
    let inner_w = (clip.w - pad * 2.0).max(0.0);
    let btn_h = BUTTON_SMALL.min(header.h);
    let btn_y = header.y + (header.h - btn_h) * 0.5;
    let has_left_controls = controls_left_inset > header.x;
    let inbox_right = clip.right() - pad;
    let min_x = if has_left_controls {
        (controls_left_inset + 6.0).min(inbox_right)
    } else {
        clip.x + pad
    };
    let desired_inbox_w = if badge_w > 0.0 {
        NAV_INBOX_BADGE_OFFSET_X + badge_w + NAV_INBOX_BADGE_PAD_RIGHT
    } else {
        BUTTON_SMALL
    };
    let inbox_w = desired_inbox_w.min((inbox_right - min_x).max(0.0));
    let inbox = Rect::new((inbox_right - inbox_w).max(min_x), btn_y, inbox_w, btn_h);
    let badge = (badge_w > 0.0 && inbox_w >= NAV_INBOX_BADGE_OFFSET_X + badge_w).then(|| {
        Rect::new(
            inbox.x + NAV_INBOX_BADGE_OFFSET_X,
            inbox.y + (inbox.h - NAV_INBOX_BADGE_HEIGHT) * 0.5,
            badge_w,
            NAV_INBOX_BADGE_HEIGHT,
        )
    });
    let brand = (!has_left_controls)
        .then(|| {
            let w = (inbox.x - 6.0 - min_x).max(0.0);
            Rect::new(min_x, header.y, w, header.h)
        })
        .filter(|r| r.w > 0.0);
    let (search, clear, list_top) = if show_search {
        let search_rect = Rect::new(clip.x + pad, header.bottom() + 4.0, inner_w, 30.0);
        let clear_rect = has_query
            .then(|| Rect::new(search_rect.right() - 24.0, search_rect.y + 6.0, 18.0, 18.0));
        (Some(search_rect), clear_rect, search_rect.bottom() + 8.0)
    } else {
        (None, None, header.bottom() + 6.0)
    };
    let list = Rect::new(
        clip.x,
        list_top,
        clip.w,
        (clip.bottom() - list_top - 4.0).max(0.0),
    );
    NavTopGeometry {
        header,
        brand,
        inbox,
        badge,
        search,
        clear,
        list,
    }
}

pub(in crate::draw) fn inbox_badge_label(unread: usize) -> Option<String> {
    if unread == 0 {
        None
    } else if unread > 99 {
        Some("99+".to_owned())
    } else {
        Some(unread.to_string())
    }
}
