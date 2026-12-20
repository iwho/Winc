//! Agent panel header and session actions.

use super::*;

pub(super) fn draw_session_actions(
    app: &App,
    frame: &mut Frame<'_>,
    panel: &mut Panel,
    new: Rect,
    history: Rect,
) {
    let p = &*app.palette;
    let project_matches = app.agent_matches_workspace(panel);
    let connect_stalled =
        panel.stall_state(Instant::now(), app.config.agent_stall_timeout())
            == Some(StallReason::Connecting);
    let action = if !project_matches && panel.root.is_some() {
        Hit::SwitchProject
    } else if panel.connection == Connection::Ready {
        Hit::New
    } else if connect_stalled {
        Hit::ForceReconnect
    } else {
        Hit::Retry
    };
    let enabled = panel.connection == Connection::Ready
        || connect_stalled
        || (panel.connection != Connection::Connecting && !panel.any_active());
    let (x, y) = app.mouse();
    for (button, hit, active) in [
        (new, action, enabled),
        (
            history,
            Hit::Show(Tab::History),
            panel.connection == Connection::Ready,
        ),
    ] {
        if button.w <= 0.0 || button.h <= 0.0 {
            continue;
        }
        draw_button_rounded(
            frame,
            p,
            button,
            button,
            active && button.contains(x, y),
            false,
            RADIUS_BAR,
        );
        let color = if active { p.text_muted } else { p.text_dim };
        match hit {
            Hit::New => super::icon::draw_new_conversation(frame, center(button), color, button),
            Hit::Show(_) => icons::history(frame, center(button), color, button),
            _ => icons::refresh(frame, center(button), color, button),
        }
        if active {
            panel.hits.push((button, hit));
        }
    }
}

/// 绘制指定圆角半径的按钮底色。顶部栏中的 Agent 操作按钮使用更明显的胶囊圆角。
fn draw_button_rounded(
    frame: &mut Frame<'_>,
    p: &Palette,
    rect: Rect,
    clip: Rect,
    hovered: bool,
    on: bool,
    radius: f32,
) {
    if on {
        frame.rect_clipped(rect, radius, p.selected_inactive, clip);
    }
    if hovered {
        frame.rect_clipped(rect, radius, p.hover, clip);
    }
}

pub(super) fn draw_caption(
    app: &mut App,
    frame: &mut Frame<'_>,
    panel: &mut Panel,
    area: Rect,
    body: Rect,
) -> Option<Rect> {
    let p = app.palette.clone();
    let (x, y) = app.mouse();
    let caption = app.layout.top_bar;
    let overlaps_caption = |rect: Rect| rect.y < caption.bottom() && rect.bottom() > caption.y;
    // Like the terminal, keep the sidebar toggle and the window buttons clear.
    // The sidebar toggle is already positioned beyond the native traffic lights.
    let toggle = app.layout.sidebar_button;
    let start = if overlaps_caption(toggle) {
        body.x.max(toggle.right() + TAB_GAP)
    } else {
        body.x
    };
    let controls = app.layout.controls;
    let end = if controls.w > 0.0 && overlaps_caption(controls) {
        (controls.x - TAB_GAP).min(body.right())
    } else {
        body.right()
    };
    let caption_row = Rect::new(start, caption.y, (end - start).max(0.0), caption.h);
    let button_y = caption_row.y + (caption_row.h - BUTTON) / 2.0;
    let gap = if caption_row.w >= 3.0 * BUTTON + 4.0 * TAB_GAP {
        TAB_GAP
    } else {
        BUTTON_GAP
    };
    let header_button_width = BUTTON.min((caption_row.w * 0.20).max(18.0));
    let step = header_button_width + gap;
    let button = |right| {
        Rect::new(
            right - header_button_width,
            button_y,
            header_button_width,
            BUTTON,
        )
    };
    let close = button(caption_row.right());
    let split = button(caption_row.right() - step);
    let maximize = button(caption_row.right() - 2.0 * step);
    let icon = Rect::new(
        caption_row.x,
        caption_row.y + (caption_row.h - BUTTON_SMALL) / 2.0,
        BUTTON_SMALL,
        BUTTON_SMALL,
    );
    frame.rect_clipped(icon, RADIUS_ROW, p.selected, caption_row);
    super::icon::draw_agent_mark(frame, center(icon), p.accent, icon);
    let tabs_x = icon.right() + TAB_GAP;
    let tabs = Rect::new(
        tabs_x,
        icon.y,
        (maximize.x - gap - tabs_x).max(0.0),
        BUTTON_SMALL,
    );
    let worktree_button = draw_workspace_tabs(app, frame, panel, tabs);

    let maximize = maximize.intersect(caption_row);
    let close = close.intersect(caption_row);
    if app.agent_split.open {
        icons::shrink(frame, center(maximize), p.text_dim, maximize);
    } else {
        draw_button(frame, &p, maximize, area, maximize.contains(x, y), false);
        if panel.maximized {
            icons::shrink(frame, center(maximize), p.text_muted, maximize);
        } else {
            icons::expand(frame, center(maximize), p.text_muted, maximize);
        }
        if maximize.w > 0.0 {
            panel.hits.push((maximize, Hit::Maximize));
        }
    }
    let split = split.intersect(caption_row);
    draw_button(
        frame,
        &p,
        split,
        area,
        split.contains(x, y),
        app.agent_split.open,
    );
    icons::split(frame, center(split), p.text_muted, split);
    if split.w > 0.0 {
        panel.hits.push((split, Hit::Split));
    }
    draw_button(frame, &p, close, area, close.contains(x, y), false);
    icons::collapse(
        frame,
        center(close),
        icons::Direction::Right,
        p.text_muted,
        close,
    );
    if close.w > 0.0 {
        panel.hits.push((close, Hit::Close));
    }

    worktree_button
}

pub(super) fn draw_session_header(
    app: &App,
    frame: &mut Frame<'_>,
    panel: &mut Panel,
    body: Rect,
) -> (f32, bool) {
    let p = &*app.palette;
    let (x, y) = app.mouse();
    let gap = BUTTON_GAP;
    let separator_width = 1.0;
    let action_row = Rect::new(
        body.x,
        app.layout.top_bar.bottom() + BUTTON_GAP,
        body.w,
        BUTTON_SMALL,
    );
    let action_button_width = BUTTON.min(((action_row.w - 40.0 - 3.0 * gap) / 2.0).max(18.0));
    let history = Rect::new(
        action_row.right() - action_button_width,
        action_row.y,
        action_button_width,
        action_row.h,
    );
    let new = Rect::new(
        history.x - gap - action_button_width,
        action_row.y,
        action_button_width,
        action_row.h,
    );
    let separator = Rect::new(
        new.x - gap - separator_width,
        action_row.y + 6.0,
        separator_width,
        BUTTON_SMALL - 12.0,
    );
    let title = Rect::new(
        action_row.x,
        action_row.y,
        (separator.x - action_row.x).max(0.0),
        action_row.h,
    );
    let project_matches = app.agent_matches_workspace(panel);
    if title.w > 0.0 {
        let backend = panel.backend.name();
        let width =
            (frame.measure_compat(AgentFont::Ui, app.fonts.ui, backend) + 30.0).min(title.w);
        let button = Rect::new(title.x, title.y, width, title.h);
        draw_button(
            frame,
            p,
            button,
            action_row,
            button.contains(x, y),
            panel.tab == Tab::Backends,
        );
        let label = ellipsize(frame, backend, app.fonts.ui, (button.w - 28.0).max(0.0));
        ui_text(frame, app, button.x + 8.0, button, &label, p.text, button);
        icons::chevron(
            frame,
            (button.right() - 10.0, center(button).1),
            6.0,
            icons::Direction::Down,
            p.text_muted,
            button,
        );
        panel.hits.push((button, Hit::Show(Tab::Backends)));
        if let Some(session) = panel.session_title() {
            let session_area = Rect::new(
                button.right() + TAB_GAP,
                title.y,
                (title.right() - button.right() - TAB_GAP).max(0.0),
                title.h,
            );
            let label = ellipsize(frame, session, app.fonts.ui, session_area.w);
            ui_text(
                frame,
                app,
                session_area.x,
                session_area,
                &label,
                p.text_muted,
                session_area,
            );
        }
    }
    draw_session_actions(
        app,
        frame,
        panel,
        new.intersect(action_row),
        history.intersect(action_row),
    );
    frame.rect(separator.intersect(action_row), p.border);
    (action_row.bottom(), project_matches)
}
