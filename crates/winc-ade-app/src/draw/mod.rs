//! Winc ADE 界面绘制逻辑（原生 Winc 圆角卡片岛 + Orca 式侧栏操作 + 底部状态栏）。
//!
//! 视觉原则：
//! - 窗口底色使用 `p.frame_bg`，左/中/右三块内容以 `RADIUS_ISLAND`（10px）浮动圆角卡片呈现，
//!   卡片间留出 `ISLAND_GAP`（6px）自然间距，避免生硬的全屏 1px 网格线。
//! - 去掉独立通栏顶部栏：新建项目、新建会话、新建 Worktree 均以 `+` 图标按钮收敛到左导航栏，
//!   后端切换、Diff 开关、设置入口收敛到底部状态栏。
//! - 内部卡片使用 `p.group_bg` + 极淡描边 `p.border.alpha(0.38)`，主强调色使用
//!   `p.accent_fill` + `p.text_on_accent`，与经典 Winc 配色语义完全一致。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use cpui_render::{Color, Font, Frame, LineCap, LineJoin, Rect, Stroke, StrokeStyle};
use winc_i18n::t;
use winc_ade_runtime::{
    ApprovalDecision, Backend, BotItemKind, BotItemRecord, BotItemStatus, BotItemVerdict,
    DiffChange, DispatchRecord, DispatchStatus, InboxItem, InboxKind, InboxState, ProjectRecord,
    RuntimeSnapshot, ScheduleRecord, ScheduleRunState, ScheduleTriggerKind, SessionRecord,
    SessionStatus, TranscriptEntry, TranscriptKind, WorktreeCheckSummary, format_schedule_cadence,
    format_schedule_next_hint, schedule_run_key,
};
use winc_app::shell::{
    ShellAgentSession, ShellEditorLock, ShellFonts, ShellGitStatus, ShellProxyStatus,
};
use winc_app::ui_kit::{
    TextField, draw_client_icon, draw_mono_svg_icon, draw_winc_button, draw_winc_surface, icons,
};
use winc_theme::{
    BUTTON_SMALL, ISLAND_MARGIN, Palette, RADIUS_ISLAND, RADIUS_POPUP, RADIUS_ROW, RADIUS_TAB,
    TAB_GAP, TAB_HEIGHT, TOP_BAR, TREE_ROW,
};

mod bot_overview;
use bot_overview::draw_bot_panel_overview;

use crate::layout::{
    AdeLayout, BotPanelTab, COMPOSER_HEIGHT, DRAG_STRIP_HEIGHT, FocusTarget, HitRegion, HitTarget,
    MainView, PANE_HEADER_HEIGHT, RightPaneMode,
};

mod bot_panel;
mod cards;
mod modals;
mod nav;
mod session;
#[cfg(test)]
mod tests;
mod types;
mod widgets;

use bot_panel::*;
use cards::*;
pub use modals::draw_quota_popover_overlay;
use modals::*;
use nav::*;
use session::*;
pub use types::{
    BotEntry, BotMenuState, BotModalState, BotPanelState, BotSyncModalState, DrawOutput,
    DrawState, PendingWorktreeRemoval,
};
pub(crate) use types::same_path;
pub(crate) use widgets::{BADGE_COLOR_COUNT, badge_slot_hash};
use widgets::*;

/// 将主工作区卡片 `layout.main` 内缩为原生 `winc-agent` 挂载矩形：
/// 顶部留 2px（与右栏 `tools_rect` 对齐，使会话 tab 与右栏图标行中心一致），左右与底部留 4px。
pub(super) fn agent_body_rect(main: Rect) -> Rect {
    Rect::new(
        main.x + 4.0,
        main.y + 2.0,
        (main.w - 8.0).max(0.0),
        (main.h - 6.0).max(0.0),
    )
}

/// 绘制整个 ADE 主界面（左导航 / 主工作区 / 审阅区 / 功能区浮动圆角卡片 + 底部状态栏）。
pub fn draw_shell(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
) -> DrawOutput {
    let mut out = DrawOutput::default();
    let layout = state.layout;
    let island_edge = p.border.alpha(0.30);

    // 浮动圆角卡片：左导航 + 可选主工作区 + 可选审阅区/编辑器 + 可选右侧功能区。
    draw_surface(
        frame,
        layout.nav,
        p.sidebar_bg,
        island_edge,
        RADIUS_ISLAND,
        layout.bounds,
    );
    if layout.main_visible {
        draw_surface(
            frame,
            layout.main,
            p.editor_bg,
            island_edge,
            RADIUS_ISLAND,
            layout.bounds,
        );
    }
    if let Some(rev) = layout.review {
        draw_surface(
            frame,
            rev,
            p.editor_bg,
            island_edge,
            RADIUS_ISLAND,
            layout.bounds,
        );
    }
    if let Some(tools_rect) = layout.diff {
        draw_surface(
            frame,
            tools_rect,
            p.sidebar_bg,
            island_edge,
            RADIUS_ISLAND,
            layout.bounds,
        );
    }

    let wt_picker_anchor = draw_nav_card(frame, p, fonts, state, &mut out);
    if layout.main_visible {
        match state.view {
            MainView::Session => {
                if state.mount_real_agent && state.selected_worktree.is_some() {
                    // 留出 4px 边距以避开 10px 圆角岛边缘，把主工作区交给原生 `winc-agent` 面板渲染与交互。
                    out.agent_rect = Some(agent_body_rect(layout.main));
                } else {
                    draw_session_card(frame, p, fonts, state, &mut out);
                }
            }
            MainView::Delivery => bot_overview::dashboard(frame, p, fonts, state, &mut out),
            MainView::Inbox => draw_inbox_card(frame, p, fonts, state, &mut out),
        }
    }
    if let Some(pane) = layout.review.or(out.agent_rect.map(|_| layout.main))
        && state.bot_modal.is_none()
        && state.bot_sync_modal.is_none()
    {
        let right =
            (pane.right() - 8.0).min(layout.bounds.right() - state.controls_right_inset - 4.0);
        if right - pane.x >= BUTTON_SMALL + 4.0 && pane.h >= 30.0 {
            let button_y = if layout.review.is_some() {
                // 审阅/编辑器头部高 30px，垂直居中放置切换按钮。
                let header_h = 30.0_f32.min(pane.h);
                pane.y + ((header_h - BUTTON_SMALL) * 0.5).max(0.0)
            } else {
                // Agent 模式下与原生 session tab 严格水平对齐（与右栏顶栏同为 TOP_BAR = 36px，顶部内缩 2px）。
                let agent_y = out.agent_rect.map_or(pane.y, |r| r.y);
                agent_y + (TOP_BAR - BUTTON_SMALL) * 0.5
            };
            let button = Rect::new(right - BUTTON_SMALL, button_y, BUTTON_SMALL, BUTTON_SMALL);
            out.mode_button = Some(button);
            out.hits.push(HitRegion {
                rect: button,
                target: HitTarget::ToggleEditorMode,
            });
            out.caption_excludes.push(button);
        }
    }
    if let Some(rev) = layout.review {
        let header_h = 30.0_f32.min(rev.h);
        let header = Rect::new(rev.x, rev.y, rev.w, header_h);
        let label = match state.right_mode {
            RightPaneMode::FullscreenEditor => t!("ade-pane-fullscreen-editor"),
            RightPaneMode::ExternalEditor => t!("ade-pane-external-editor"),
            _ => t!("ade-common-review"),
        };
        let label_clip = Rect::new(
            header.x,
            header.y,
            out.mode_button
                .map_or(header.w, |button| (button.x - header.x - 4.0).max(0.0)),
            header.h,
        );
        frame.text(
            Font::ui(fonts.ui_small).bold(),
            (header.x + 12.0, fonts.ui_baseline(header, fonts.ui_small)),
            label,
            p.text_muted,
            label_clip,
        );
        frame.rect_clipped(
            Rect::new(
                rev.x + 1.0,
                header.bottom() - 1.0,
                (rev.w - 2.0).max(0.0),
                1.0,
            ),
            0.0,
            p.border.alpha(0.32),
            rev,
        );
        let body = Rect::new(
            rev.x + 4.0,
            header.bottom(),
            (rev.w - 6.0).max(0.0),
            (rev.bottom() - header.bottom() - 2.0).max(0.0),
        );
        if state.mount_real_agent {
            out.editor_rect = Some(body);
        } else {
            draw_diff_card(frame, p, fonts, state, body, &mut out);
        }
    }
    if let Some(tools_rect) = layout.diff {
        if state.shows_bot_tools {
            out.tools_rect = Some(Rect::new(
                tools_rect.x + 4.0,
                tools_rect.y + 2.0,
                (tools_rect.w - 6.0).max(0.0),
                (tools_rect.h - 4.0).max(0.0),
            ));
            draw_bot_panel_card(frame, p, fonts, state, tools_rect, &mut out);
        } else if state.mount_real_agent {
            // 与顶部窗口控制按钮（— □ ×）同一行对齐，让「文件 / 搜索 / Git」按钮紧贴右栏顶部左侧；
            // 左侧留出 4px 间距，避免与分隔条 ±2px 命中热区重叠导致拖拽抢占。
            let body = Rect::new(
                tools_rect.x + 4.0,
                tools_rect.y + 2.0,
                (tools_rect.w - 6.0).max(0.0),
                (tools_rect.h - 4.0).max(0.0),
            );
            out.tools_rect = Some(body);
        } else {
            draw_diff_card(frame, p, fonts, state, tools_rect, &mut out);
        }
    }
    // 悬停或拖动分隔条时给出柔和强调色指示线
    if let Some(div) = state.active_divider {
        let r = match div {
            crate::layout::DragDivider::Nav => Some(layout.nav_divider),
            crate::layout::DragDivider::Diff => layout.diff_divider,
        };
        if let Some(r) = r {
            let line = Rect::new(
                r.x + (r.w - 2.0) * 0.5,
                r.y + 12.0,
                2.0,
                (r.h - 24.0).max(0.0),
            );
            frame.rect_clipped(line, 1.0, p.accent.alpha(0.55), layout.bounds);
        }
    }
    draw_status_bar(frame, p, fonts, state, &mut out);
    if let (Some((repo, wt)), Some(anchor)) = (state.wt_client_picker, wt_picker_anchor) {
        draw_client_picker_popover(
            frame,
            p,
            fonts,
            state.client_order,
            anchor,
            layout.nav,
            state.hover,
            &mut out,
            true,
            Some(layout.bounds),
            |backend| HitTarget::NewSessionInWorktreeWithBackend {
                repo: repo.to_path_buf(),
                worktree: wt.to_path_buf(),
                backend,
            },
        );
    }
    if let Some(menu) = &state.bot_menu {
        draw_bot_context_menu(frame, p, fonts, state, menu, &mut out);
    }
    if let Some(modal) = &state.bot_modal {
        // 弹窗打开时隐藏原生挂载矩形，避免宿主在壳层之后绘制并覆盖弹窗。
        out.agent_rect = None;
        out.editor_rect = None;
        out.tools_rect = None;
        draw_bot_modal(frame, p, fonts, state, modal, &mut out);
    }
    if let Some(modal) = &state.bot_sync_modal {
        out.agent_rect = None;
        out.editor_rect = None;
        out.tools_rect = None;
        out.hits.clear();
        draw_bot_sync_modal(frame, p, fonts, state, modal, &mut out);
    }
    out
}

pub(super) fn draw_mode_button(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    bounds: Rect,
    button: Rect,
    hovered: bool,
    returns_to_agent: bool,
) {
    draw_winc_button(frame, p, button, bounds, hovered, false);
    let center = (button.x + button.w * 0.5, button.y + button.h * 0.5);
    let color = if hovered { p.text } else { p.text_muted };
    let hint = if returns_to_agent {
        icons::sparkle(frame, center, color, button);
        t!("ade-pane-back-to-agent")
    } else {
        icons::code(frame, center, color, button);
        t!("ade-pane-switch-to-editor")
    };
    if hovered {
        let font = Font::ui(fonts.ui_small);
        let width = frame.measure(font, hint) + 16.0;
        let tooltip = Rect::new(
            (button.right() - width).max(bounds.x),
            button.bottom() + 4.0,
            width,
            24.0,
        );
        draw_surface(frame, tooltip, p.editor_bg, p.border, 4.0, bounds);
        frame.text(
            font,
            (tooltip.x + 8.0, fonts.ui_baseline(tooltip, fonts.ui_small)),
            hint,
            p.text,
            tooltip.intersect(bounds),
        );
    }
}
