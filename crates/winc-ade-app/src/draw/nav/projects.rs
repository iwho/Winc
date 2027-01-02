//! 左侧导航栏「项目」分区绘制（项目标题、工作树卡片与线程列表）。

use super::*;
use super::rows::*;

/// 绘制左侧导航栏的「项目」分区（项目标题、工作树卡片、菜单/输入框与会话行）。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_projects_section(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    out: &mut DrawOutput,
    list: Rect,
    pad: f32,
    inner_w: f32,
    query: &str,
    y_out: &mut f32,
    wt_picker_anchor_out: &mut Option<Rect>,
) {
    let mut y = *y_out;
    let mut wt_picker_anchor = *wt_picker_anchor_out;
    // 3. 项目分区（可整体收起；每个项目点击标题行即可收起/展开其工作树卡片）
    let proj_hdr = Rect::new(list.x + pad, y, inner_w, 24.0);
    if proj_hdr.bottom() >= list.y && proj_hdr.y <= list.bottom() {
        let projects_label = t!("ade-nav-projects");
        let title_w = frame.measure(Font::ui(fonts.ui_small).bold(), projects_label) + 10.0;
        let title_rect = Rect::new(proj_hdr.x, proj_hdr.y, title_w, proj_hdr.h);
        frame.text(
            Font::ui(fonts.ui_small).bold(),
            (
                proj_hdr.x + 2.0,
                fonts.ui_baseline(proj_hdr, fonts.ui_small),
            ),
            projects_label,
            if proj_hdr.contains(state.hover.0, state.hover.1) {
                p.text
            } else {
                p.text_muted
            },
            list,
        );
        push_hit(out, title_rect, list, HitTarget::ToggleProjectsSection);

        let add_proj = Rect::new(proj_hdr.right() - 22.0, proj_hdr.y + 2.0, 20.0, 20.0);
        draw_tiny_icon(frame, p, add_proj, state.hover, list, |f, c, col, cl| {
            icons::plus(f, c, 9.0, col, cl);
        });
        push_hit(out, add_proj, list, HitTarget::AddProject);
    }
    y += 30.0;

    if !state.projects_collapsed {
        if state.snapshot.projects.is_empty() {
            let hint = Rect::new(list.x + pad + 2.0, y, inner_w, TREE_ROW);
            if hint.bottom() >= list.y && hint.y <= list.bottom() {
                frame.text(
                    Font::ui(fonts.ui_small),
                    (hint.x, fonts.ui_baseline(hint, fonts.ui_small)),
                    t!("ade-nav-projects-empty"),
                    p.text_dim,
                    list,
                );
            }
            y += TREE_ROW + 6.0;
        } else {
            let project_slots =
                resolve_project_badge_colors(&state.snapshot.projects, p.badges.len());
            for (proj_idx, proj) in state.snapshot.projects.iter().enumerate() {
                let is_home = proj.name.eq_ignore_ascii_case("home");
                let wts = state
                    .snapshot
                    .worktrees
                    .get(&proj.root)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let session_matches_proj = |s: &ShellAgentSession| {
                    s.title.to_ascii_lowercase().contains(query)
                        || s.backend_key.to_ascii_lowercase().contains(query)
                };
                let proj_match = query.is_empty()
                    || proj.name.to_ascii_lowercase().contains(query)
                    || wts.iter().any(|w| {
                        w.branch
                            .as_deref()
                            .unwrap_or("")
                            .to_ascii_lowercase()
                            .contains(query)
                    })
                    || state.agent_sessions.iter().any(|s| {
                        s.bot_id.is_none()
                            && wts.iter().any(|w| w.path == s.worktree)
                            && session_matches_proj(s)
                    })
                    || state.snapshot.sessions.iter().any(|s| {
                        s.project_root == proj.root && s.title.to_ascii_lowercase().contains(query)
                    });
                if !proj_match {
                    continue;
                }

                let collapsed = query.is_empty()
                    && state
                        .collapsed_projects
                        .iter()
                        .any(|p| same_path(p, &proj.root));
                let proj_row = Rect::new(list.x + pad - 2.0, y, inner_w + 4.0, 28.0);
                if proj_row.bottom() >= list.y && proj_row.y <= list.bottom() {
                    let hovered = proj_row.contains(state.hover.0, state.hover.1);
                    if hovered {
                        frame.rect_clipped(proj_row, RADIUS_ROW, p.hover, list);
                    }
                    // 项目小圆角徽章（或 Home 小房子图标）
                    let label_x = if is_home {
                        draw_home_icon(
                            frame,
                            (proj_row.x + 12.0, proj_row.y + proj_row.h * 0.5),
                            p.text_muted,
                            list,
                        );
                        proj_row.x + 26.0
                    } else {
                        let badge = Rect::new(proj_row.x + 3.0, proj_row.y + 4.0, 20.0, 20.0);
                        let (bg, fg) = p.badges[project_slots[proj_idx] % p.badges.len()];
                        frame.rect_clipped(badge, 5.0, bg, list);
                        let mono = project_monogram(&proj.name);
                        let mw = frame.measure(Font::ui(9.0).bold(), &mono);
                        frame.text(
                            Font::ui(9.0).bold(),
                            (
                                badge.x + (badge.w - mw) * 0.5,
                                fonts.ui_baseline(badge, 9.0),
                            ),
                            &mono,
                            fg,
                            list,
                        );
                        badge.right() + 8.0
                    };
                    let name_w = frame.measure(Font::ui(fonts.ui).bold(), &proj.name);
                    let max_nw = (proj_row.right() - label_x - 56.0).max(20.0);
                    let name = ellipsize(frame, &proj.name, fonts.ui, max_nw);
                    frame.text(
                        Font::ui(fonts.ui).bold(),
                        (label_x, fonts.ui_baseline(proj_row, fonts.ui)),
                        &name,
                        p.text,
                        list,
                    );
                    if !is_home {
                        let wt_ic_x =
                            (label_x + name_w.min(max_nw) + 12.0).min(proj_row.right() - 48.0);
                        icons::worktree_small(
                            frame,
                            (wt_ic_x, proj_row.y + proj_row.h * 0.5),
                            p.text_dim,
                            list,
                        );
                    }
                    push_hit(
                        out,
                        proj_row,
                        list,
                        HitTarget::ToggleProject(proj.root.clone()),
                    );

                    if hovered
                        || state.wt_input_project == Some(&proj.root)
                        || state.wt_menu_project == Some(&proj.root)
                    {
                        let add_wt =
                            Rect::new(proj_row.right() - 22.0, proj_row.y + 4.0, 20.0, 20.0);
                        draw_tiny_icon(frame, p, add_wt, state.hover, list, |f, c, col, cl| {
                            icons::plus(f, c, 9.0, col, cl);
                        });
                        push_hit(
                            out,
                            add_wt,
                            list,
                            HitTarget::ToggleWorktreeInput(proj.root.clone()),
                        );

                        let more_rect = Rect::new(add_wt.x - 21.0, proj_row.y + 4.0, 20.0, 20.0);
                        let more_on = state.wt_menu_project == Some(&proj.root);
                        draw_winc_button(
                            frame,
                            p,
                            more_rect,
                            list,
                            more_rect.contains(state.hover.0, state.hover.1),
                            more_on,
                        );
                        let mcx = more_rect.x + more_rect.w * 0.5;
                        let mcy = more_rect.y + more_rect.h * 0.5;
                        let mcol = if more_on || more_rect.contains(state.hover.0, state.hover.1) {
                            p.text
                        } else {
                            p.text_muted
                        };
                        for dx in [-4.0_f32, 0.0, 4.0] {
                            frame.rect_clipped(
                                Rect::new(mcx + dx - 1.0, mcy - 1.0, 2.2, 2.2),
                                1.1,
                                mcol,
                                list,
                            );
                        }
                        push_hit(
                            out,
                            more_rect,
                            list,
                            HitTarget::ToggleWorktreeMenu(proj.root.clone()),
                        );

                        let chev_rect = Rect::new(more_rect.x - 21.0, proj_row.y + 4.0, 20.0, 20.0);
                        draw_tiny_icon(frame, p, chev_rect, state.hover, list, |f, c, col, cl| {
                            icons::chevron(
                                f,
                                c,
                                7.0,
                                if collapsed {
                                    icons::Direction::Right
                                } else {
                                    icons::Direction::Down
                                },
                                col,
                                cl,
                            );
                        });
                        push_hit(
                            out,
                            chev_rect,
                            list,
                            HitTarget::ToggleProject(proj.root.clone()),
                        );
                    } else if wts.len() > 1 {
                        // 即使未悬停，如果存在隐藏工作区也给出极淡的 `···` 指示，方便用户找到显隐入口。
                        let vis_count =
                            state.visible_worktrees.get(&proj.root).map_or(1, |list_v| {
                                wts.iter()
                                    .filter(|w| list_v.iter().any(|p| p == &w.path))
                                    .count()
                            });
                        if vis_count < wts.len() {
                            let more_rect =
                                Rect::new(proj_row.right() - 22.0, proj_row.y + 4.0, 20.0, 20.0);
                            let mcx = more_rect.x + more_rect.w * 0.5;
                            let mcy = more_rect.y + more_rect.h * 0.5;
                            for dx in [-4.0_f32, 0.0, 4.0] {
                                frame.rect_clipped(
                                    Rect::new(mcx + dx - 1.0, mcy - 1.0, 2.2, 2.2),
                                    1.1,
                                    p.text_dim,
                                    list,
                                );
                            }
                            push_hit(
                                out,
                                more_rect,
                                list,
                                HitTarget::ToggleWorktreeMenu(proj.root.clone()),
                            );
                        }
                    }
                }
                y += 32.0;

                // `···` 工作区显隐管理弹层（列出项目下全部工作树，支持勾选显示/隐藏，并配置默认派工客户端）
                if state.wt_menu_project == Some(&proj.root) {
                    let row_count = wts.len().max(1);
                    let default_section_h = 56.0;
                    let menu_h = 26.0 + row_count as f32 * 26.0 + default_section_h;
                    let menu_rect = Rect::new(list.x + pad, y, inner_w, menu_h);
                    if menu_rect.bottom() >= list.y && menu_rect.y <= list.bottom() {
                        draw_winc_surface(
                            frame,
                            menu_rect,
                            p.popup_bg,
                            p.popup_border,
                            RADIUS_POPUP,
                            list,
                        );
                        let vis_set = state.visible_worktrees.get(&proj.root);
                        let vis_count = if wts.is_empty() {
                            1
                        } else {
                            vis_set.map_or(1, |list_v| {
                                wts.iter()
                                    .filter(|w| list_v.iter().any(|p| p == &w.path))
                                    .count()
                            })
                        };
                        let hdr_txt = t!(
                            "ade-nav-show-workspaces",
                            visible = vis_count,
                            total = wts.len().max(1),
                        );
                        frame.text(
                            Font::ui(fonts.ui_small).bold(),
                            (menu_rect.x + 10.0, menu_rect.y + 17.0),
                            &hdr_txt,
                            p.text_muted,
                            list,
                        );
                        let rf = Rect::new(menu_rect.right() - 24.0, menu_rect.y + 4.0, 18.0, 18.0);
                        draw_tiny_icon(frame, p, rf, state.hover, list, |f, c, col, cl| {
                            icons::refresh(f, c, col, cl);
                        });
                        push_hit(
                            out,
                            rf,
                            list,
                            HitTarget::RefreshWorktrees(proj.root.clone()),
                        );

                        let mut my = menu_rect.y + 26.0;
                        if wts.is_empty() {
                            frame.text(
                                Font::ui(fonts.ui_small),
                                (menu_rect.x + 10.0, my + 16.0),
                                t!("ade-nav-no-extra-worktrees"),
                                p.text_dim,
                                list,
                            );
                            my += 26.0;
                        } else {
                            for wt in wts {
                                let checked = vis_set.map_or(wt.path == proj.root, |list_v| {
                                    list_v.iter().any(|p| p == &wt.path)
                                });
                                let mrow = Rect::new(
                                    menu_rect.x + 6.0,
                                    my,
                                    (menu_rect.w - 12.0).max(20.0),
                                    24.0,
                                );
                                draw_winc_button(
                                    frame,
                                    p,
                                    mrow,
                                    list,
                                    mrow.contains(state.hover.0, state.hover.1),
                                    false,
                                );
                                if checked {
                                    icons::done(
                                        frame,
                                        (mrow.x + 11.0, mrow.y + mrow.h * 0.5),
                                        p.accent,
                                        list,
                                    );
                                }
                                let label = wt
                                    .branch
                                    .as_deref()
                                    .or_else(|| wt.path.file_name().and_then(|s| s.to_str()))
                                    .unwrap_or("worktree");
                                let text = ellipsize(
                                    frame,
                                    label,
                                    fonts.ui_small,
                                    (mrow.w - 28.0).max(20.0),
                                );
                                frame.text(
                                    Font::ui(fonts.ui_small),
                                    (mrow.x + 24.0, fonts.ui_baseline(mrow, fonts.ui_small)),
                                    &text,
                                    if checked { p.text } else { p.text_muted },
                                    list,
                                );
                                push_hit(
                                    out,
                                    mrow,
                                    list,
                                    HitTarget::ToggleWorktreeVisibility(
                                        proj.root.clone(),
                                        wt.path.clone(),
                                    ),
                                );
                                my += 26.0;
                            }
                        }

                        // 默认派工客户端配置（优先于来源 Bot 的默认客户端）
                        let sep_y = my + 3.0;
                        frame.rect_clipped(
                            Rect::new(
                                menu_rect.x + 8.0,
                                sep_y,
                                (menu_rect.w - 16.0).max(8.0),
                                1.0,
                            ),
                            0.0,
                            p.border.alpha(0.45),
                            list,
                        );
                        let lbl_y = sep_y + 15.0;
                        let selected_label = proj
                            .backend
                            .map_or(t!("ade-nav-follow-bot"), Backend::name);
                        let default_hdr = t!("ade-nav-default-client", client = selected_label);
                        let default_hdr = ellipsize(
                            frame,
                            &default_hdr,
                            fonts.ui_small,
                            (menu_rect.w - 20.0).max(20.0),
                        );
                        frame.text(
                            Font::ui(fonts.ui_small),
                            (menu_rect.x + 10.0, lbl_y),
                            &default_hdr,
                            p.text_muted,
                            list,
                        );
                        let pill_y = sep_y + 21.0;
                        let pill_h = 24.0;
                        let pill_gap = 4.0;
                        let total_w = (menu_rect.w - 16.0).max(40.0);
                        let pill_w = (total_w - pill_gap * 4.0) / 5.0;
                        let opts: [Option<Backend>; 5] = [
                            None,
                            Some(state.client_order[0]),
                            Some(state.client_order[1]),
                            Some(state.client_order[2]),
                            Some(state.client_order[3]),
                        ];
                        for (i, opt) in opts.into_iter().enumerate() {
                            let r = Rect::new(
                                menu_rect.x + 8.0 + i as f32 * (pill_w + pill_gap),
                                pill_y,
                                pill_w,
                                pill_h,
                            );
                            let active = proj.backend == opt;
                            let hovered = r.contains(state.hover.0, state.hover.1);
                            let bg = if active {
                                p.selected_inactive
                            } else if hovered {
                                p.hover
                            } else {
                                p.group_bg
                            };
                            let edge = if active {
                                p.accent.alpha(0.75)
                            } else {
                                p.border.alpha(0.45)
                            };
                            draw_surface(frame, r, bg, edge, RADIUS_ROW, list);
                            let fg = if active { p.text } else { p.text_muted };
                            if let Some(backend) = opt {
                                draw_client_icon(
                                    frame,
                                    backend.key(),
                                    (r.x + r.w * 0.5, r.y + r.h * 0.5),
                                    12.0,
                                    fg,
                                    r,
                                );
                            } else {
                                let label = "Bot";
                                let tw = frame.measure(Font::ui(fonts.ui_small), label);
                                frame.text(
                                    Font::ui(fonts.ui_small),
                                    (
                                        r.x + (r.w - tw) * 0.5,
                                        fonts.ui_baseline(r, fonts.ui_small),
                                    ),
                                    label,
                                    fg,
                                    r,
                                );
                            }
                            push_hit(
                                out,
                                r,
                                list,
                                HitTarget::SetProjectBackend {
                                    repo: proj.root.clone(),
                                    backend: opt,
                                },
                            );
                        }
                    }
                    y += menu_h + 6.0;
                }

                if collapsed {
                    continue;
                }

                // 按需展开的内联分支输入框
                if state.wt_input_project == Some(&proj.root) {
                    let row_x = list.x + pad;
                    let input_rect = Rect::new(row_x, y, (inner_w - 30.0).max(30.0), 24.0);
                    let ok_rect = Rect::new(input_rect.right() + 4.0, y, 26.0, 24.0);
                    if input_rect.bottom() >= list.y && input_rect.y <= list.bottom() {
                        let focused = state.focus == FocusTarget::WorktreeBranch;
                        let caret = draw_text_field_single(
                            frame,
                            p,
                            fonts,
                            input_rect,
                            state.wt_branch,
                            t!("ade-nav-new-branch-placeholder"),
                            focused,
                            if focused { state.ime_preedit } else { None },
                            list,
                        );
                        if focused {
                            out.ime_cursor = caret;
                        }
                        draw_pill_button(frame, p, fonts, ok_rect, "+", true, state.hover, list);
                        push_hit(out, input_rect, list, HitTarget::FocusWorktreeInput);
                        push_hit(
                            out,
                            ok_rect,
                            list,
                            HitTarget::CreateWorktree(proj.root.clone()),
                        );
                    }
                    y += 30.0;
                }

                // 严格遵守 `···`（「显示工作区」）保存的显隐与顺序，不再强制回显已隐藏的工作区。
                let vis_order = state.visible_worktrees.get(&proj.root);
                let worktree_items: Vec<(PathBuf, String, bool)> = if wts.is_empty() {
                    vec![(proj.root.clone(), proj.name.clone(), true)]
                } else if let Some(order) = vis_order {
                    let mut out_items = Vec::new();
                    for path in order {
                        if let Some(wt) = wts.iter().find(|w| &w.path == path) {
                            let is_main = wt.path == proj.root;
                            let title = wt
                                .branch
                                .as_deref()
                                .or_else(|| wt.path.file_name().and_then(|s| s.to_str()))
                                .unwrap_or("workspace")
                                .to_owned();
                            out_items.push((wt.path.clone(), title, is_main));
                        }
                    }
                    out_items
                } else {
                    wts.iter()
                        .filter(|wt| wt.path == proj.root)
                        .map(|wt| {
                            let is_main = wt.path == proj.root;
                            let title = wt
                                .branch
                                .as_deref()
                                .or_else(|| wt.path.file_name().and_then(|s| s.to_str()))
                                .unwrap_or("workspace")
                                .to_owned();
                            (wt.path.clone(), title, is_main)
                        })
                        .collect()
                };

                for (wt_path, wt_title, is_main) in worktree_items {
                    let wt_name_match = query.is_empty()
                        || proj.name.to_ascii_lowercase().contains(query)
                        || wt_title.to_ascii_lowercase().contains(query);
                    let real_sessions: Vec<&ShellAgentSession> = if state.mount_real_agent {
                        state
                            .agent_sessions
                            .iter()
                            .filter(|s| {
                                s.bot_id.is_none()
                                    && same_path(&s.worktree, &wt_path)
                                    && (wt_name_match
                                        || s.title.to_ascii_lowercase().contains(query)
                                        || s.backend_key.to_ascii_lowercase().contains(query))
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    if !wt_name_match && real_sessions.is_empty() {
                        continue;
                    }
                    let wt_sessions: Vec<&SessionRecord> = if real_sessions.is_empty() {
                        state
                            .snapshot
                            .sessions
                            .iter()
                            .filter(|s| same_path(&s.worktree_path, &wt_path))
                            .collect()
                    } else {
                        Vec::new()
                    };
                    let session_count = if !real_sessions.is_empty() {
                        real_sessions.len()
                    } else {
                        wt_sessions.len()
                    };
                    let active_wt = state.active_worktree == Some(wt_path.as_path());
                    let expanded = (state
                        .expanded_worktrees
                        .iter()
                        .any(|p| same_path(p, &wt_path))
                        || !query.is_empty())
                        && session_count > 0;
                    let card_h = if expanded {
                        30.0 + session_count as f32 * 26.0 + 4.0
                    } else {
                        42.0
                    };
                    let card = Rect::new(list.x + pad - 2.0, y, inner_w + 4.0, card_h);
                    let header_card =
                        Rect::new(card.x, card.y, card.w, if expanded { 30.0 } else { card_h });
                    if card.bottom() >= list.y && card.y <= list.bottom() {
                        let hovered = card.contains(state.hover.0, state.hover.1);
                        if active_wt {
                            // 对齐 Orca 风格：选中工作区使用克制的中性灰底色，无强调色描边。
                            frame.rect_clipped(card, RADIUS_TAB, p.selected_inactive, list);
                        } else {
                            // 未选中工作区保持极淡近乎透明背景，悬停时整张卡片（含展开的会话）显示柔和灰底。
                            frame.rect_clipped(card, RADIUS_TAB, p.group_bg.alpha(0.04), list);
                            if hovered {
                                frame.rect_clipped(card, RADIUS_TAB, p.hover, list);
                            }
                        }

                        // 先注册整张工作区头部卡片命中（后续的展开箭头、会话图标和操作按钮优先级更高）。
                        push_hit(
                            out,
                            header_card,
                            list,
                            HitTarget::SelectWorktree(proj.root.clone(), wt_path.clone()),
                        );

                        let picker_for_this = state.wt_client_picker.is_some_and(|(repo, wt)| {
                            repo == proj.root.as_path() && wt == wt_path.as_path()
                        });
                        let show_actions = hovered || picker_for_this;
                        let status = worktree_header_status(
                            &real_sessions,
                            wt_sessions
                                .iter()
                                .any(|session| session.status == SessionStatus::Running),
                            state.unread_worktrees.contains(wt_path.as_path()),
                        );
                        let actions_on_top = expanded && show_actions;
                        let actions_w = if !actions_on_top {
                            0.0
                        } else if is_main {
                            28.0
                        } else {
                            48.0
                        };
                        let status_right = card.right() - actions_w;
                        let right_reserve = if status.is_some() || actions_on_top {
                            let mut width = actions_w;
                            if let Some(status) = status {
                                let center = (status_right - 13.0, card.y + 14.0);
                                match status {
                                    BotNavStatus::Waiting | BotNavStatus::Failed => {
                                        frame.rect_clipped(
                                            Rect::new(center.0 - 3.0, center.1 - 3.0, 6.0, 6.0),
                                            3.0,
                                            if status == BotNavStatus::Waiting {
                                                p.warning
                                            } else {
                                                p.error
                                            },
                                            list,
                                        );
                                    }
                                    BotNavStatus::Running => {
                                        if card.y + 20.0 >= list.y && card.y + 8.0 <= list.bottom()
                                        {
                                            icons::spinner(
                                                frame,
                                                center,
                                                4.5,
                                                icons::spin_turn() * 0.5,
                                                p.accent,
                                                list,
                                            );
                                            out.nav_animating = true;
                                        }
                                    }
                                    BotNavStatus::Completed => {
                                        icons::check(frame, center, 12.0, p.git_added, list);
                                    }
                                }
                                width += 20.0;
                            }
                            width
                        } else {
                            let latest_ts = wt_sessions
                                .iter()
                                .map(|s| s.updated_at)
                                .max()
                                .unwrap_or(proj.last_opened_at);
                            let time_txt = format_relative_time(latest_ts, state.now_secs);
                            let tw = frame.measure(Font::ui(fonts.ui_small), &time_txt);
                            frame.text(
                                Font::ui(fonts.ui_small),
                                (card.right() - tw - 10.0, card.y + 17.0),
                                &time_txt,
                                p.text_dim,
                                list,
                            );
                            tw + 14.0
                        };

                        let is_temp =
                            !is_main && state.temp_worktrees.iter().any(|p| same_path(p, &wt_path));
                        let source_bot = state
                            .temp_worktree_bots
                            .iter()
                            .find(|(path, _)| same_path(path, &wt_path))
                            .map(|(_, bot)| bot)
                            .filter(|bot| !bot.trim().is_empty());
                        let temp_badge_label = if source_bot.is_some() {
                            "bot"
                        } else {
                            t!("ade-common-temporary")
                        };
                        let temp_badge_w = if is_temp {
                            frame.measure(Font::ui(fonts.ui_small), temp_badge_label) + 8.0
                        } else {
                            0.0
                        };
                        let temp_space = if is_temp { temp_badge_w + 6.0 } else { 0.0 };
                        let title_x = card.x + 12.0;
                        let home_space = if is_main { 18.0 } else { 0.0 };
                        let chev_space = if session_count > 0 { 22.0 } else { 0.0 };
                        let max_tw =
                            (card.w - right_reserve - home_space - temp_space - chev_space - 20.0)
                                .max(20.0);
                        let text = ellipsize(frame, &wt_title, fonts.ui, max_tw);
                        let mut after_title_x = frame.text(
                            Font::ui(fonts.ui),
                            (title_x, card.y + 17.0),
                            &text,
                            if active_wt { p.text } else { p.text_muted },
                            list,
                        );
                        if is_main {
                            draw_home_icon(
                                frame,
                                (after_title_x + 10.0, card.y + 12.0),
                                p.text_dim,
                                list,
                            );
                            after_title_x += 18.0;
                        }
                        if is_temp {
                            let badge =
                                Rect::new(after_title_x + 6.0, card.y + 5.0, temp_badge_w, 16.0);
                            let color = if source_bot.is_some() {
                                p.accent
                            } else {
                                p.warning
                            };
                            let alpha = if source_bot.is_some()
                                && badge.contains(state.hover.0, state.hover.1)
                            {
                                0.24
                            } else {
                                0.14
                            };
                            frame.rect_clipped(badge, 4.0, color.alpha(alpha), list);
                            if let Some(bot_id) = source_bot {
                                push_hit(
                                    out,
                                    badge,
                                    list,
                                    HitTarget::OpenDispatchBot {
                                        bot_id: bot_id.clone(),
                                        worktree: wt_path.clone(),
                                    },
                                );
                            }
                            frame.text(
                                Font::ui(fonts.ui_small),
                                (badge.x + 4.0, badge.y + 11.5),
                                temp_badge_label,
                                color,
                                list,
                            );
                            after_title_x = badge.right();
                        }

                        // 展开/收起箭头位于工作区名称栏：收起时显示下方 icon 列表，展开时隐藏 icon 并显示 threads 列表。
                        if session_count > 0 {
                            let expand_rect =
                                Rect::new(after_title_x + 2.0, card.y + 4.0, 18.0, 18.0);
                            if expand_rect.contains(state.hover.0, state.hover.1) {
                                frame.rect_clipped(expand_rect, 4.0, p.hover, list);
                            }
                            icons::chevron(
                                frame,
                                (
                                    expand_rect.x + expand_rect.w * 0.5,
                                    expand_rect.y + expand_rect.h * 0.5,
                                ),
                                6.5,
                                if expanded {
                                    icons::Direction::Down
                                } else {
                                    icons::Direction::Right
                                },
                                p.text_muted,
                                list,
                            );
                            push_hit(
                                out,
                                expand_rect,
                                list,
                                HitTarget::ToggleWorktreeSessions(wt_path.clone()),
                            );
                        }

                        if show_actions {
                            let btn_y = if expanded {
                                card.y + 5.0
                            } else {
                                card.bottom() - 21.0
                            };
                            let new_s = Rect::new(
                                card.right() - if !is_main { 44.0 } else { 24.0 },
                                btn_y,
                                18.0,
                                18.0,
                            );
                            let plus_hovered = new_s.contains(state.hover.0, state.hover.1);
                            draw_winc_button(frame, p, new_s, list, plus_hovered, picker_for_this);
                            icons::plus(
                                frame,
                                (new_s.x + new_s.w * 0.5, new_s.y + new_s.h * 0.5),
                                8.0,
                                if picker_for_this || plus_hovered {
                                    p.text
                                } else {
                                    p.text_muted
                                },
                                list,
                            );
                            push_hit(
                                out,
                                new_s,
                                list,
                                HitTarget::ToggleWorktreeClientPicker(
                                    proj.root.clone(),
                                    wt_path.clone(),
                                ),
                            );
                            if picker_for_this
                                && new_s.bottom() >= list.y
                                && new_s.y <= list.bottom()
                            {
                                wt_picker_anchor = Some(new_s);
                            }

                            if !is_main {
                                let rm = Rect::new(card.right() - 24.0, btn_y, 18.0, 18.0);
                                draw_tiny_icon(frame, p, rm, state.hover, list, |f, c, col, cl| {
                                    icons::close(f, c, 7.5, col, cl);
                                });
                                push_hit(
                                    out,
                                    rm,
                                    list,
                                    HitTarget::RequestRemoveWorktree(
                                        proj.root.clone(),
                                        wt_path.clone(),
                                    ),
                                );
                            }
                        }

                        // 二选一展示：收起时显示客户端图标行，展开时隐藏图标行并展示 threads 列表。
                        if !expanded {
                            let mut ix = title_x + 2.0;
                            let iy = card.bottom() - 12.0;
                            let max_icons_right = card.right() - if !is_main { 52.0 } else { 32.0 };
                            if !real_sessions.is_empty() {
                                let total = real_sessions.len();
                                for (shown, s) in real_sessions.iter().enumerate() {
                                    let icon_rect = Rect::new(ix - 2.0, iy - 9.0, 18.0, 18.0);
                                    if shown > 0 && icon_rect.right() > max_icons_right {
                                        let rest = format!("+{}", total - shown);
                                        frame.text(
                                            Font::ui(fonts.ui_small),
                                            (ix, fonts.ui_baseline(icon_rect, fonts.ui_small)),
                                            &rest,
                                            p.text_dim,
                                            list,
                                        );
                                        break;
                                    }
                                    let is_active_s = active_wt && s.active;
                                    let ihovered = icon_rect.contains(state.hover.0, state.hover.1);
                                    if is_active_s {
                                        frame.rect_clipped(
                                            icon_rect,
                                            4.0,
                                            p.selected_inactive,
                                            list,
                                        );
                                        draw_surface(
                                            frame,
                                            icon_rect,
                                            p.selected_inactive,
                                            p.accent.alpha(0.65),
                                            4.0,
                                            list,
                                        );
                                    } else if ihovered {
                                        frame.rect_clipped(icon_rect, 4.0, p.hover, list);
                                    }
                                    let col = if is_active_s || ihovered || s.waiting || s.running {
                                        p.text
                                    } else {
                                        p.text_muted
                                    };
                                    draw_client_icon(
                                        frame,
                                        s.backend_key,
                                        (
                                            icon_rect.x + icon_rect.w * 0.5,
                                            icon_rect.y + icon_rect.h * 0.5,
                                        ),
                                        13.0,
                                        col,
                                        list,
                                    );
                                    if s.waiting || s.running || s.failed {
                                        let dot_col = if s.failed {
                                            p.error
                                        } else if s.waiting {
                                            p.warning
                                        } else {
                                            p.accent
                                        };
                                        frame.rect_clipped(
                                            Rect::new(
                                                icon_rect.right() - 4.0,
                                                icon_rect.y + 1.0,
                                                4.0,
                                                4.0,
                                            ),
                                            2.0,
                                            dot_col,
                                            list,
                                        );
                                    }
                                    push_hit(
                                        out,
                                        icon_rect,
                                        list,
                                        HitTarget::SelectAgentSession {
                                            worktree: s.worktree.clone(),
                                            backend_key: s.backend_key.to_owned(),
                                            session_id: s.id.clone(),
                                        },
                                    );
                                    ix += 20.0;
                                }
                            } else if wt_sessions.is_empty() {
                                let max_empty_w = (max_icons_right - ix).max(0.0);
                                if max_empty_w > 12.0 {
                                    let label = ellipsize(
                                        frame,
                                        t!("ade-nav-no-sessions"),
                                        fonts.ui_small,
                                        max_empty_w,
                                    );
                                    frame.text(
                                        Font::ui(fonts.ui_small),
                                        (ix, iy + fonts.ui_small * 0.35),
                                        &label,
                                        p.text_dim,
                                        list,
                                    );
                                }
                            } else {
                                let total = wt_sessions.len();
                                for (shown, s) in wt_sessions.iter().enumerate() {
                                    let icon_rect = Rect::new(ix - 2.0, iy - 9.0, 18.0, 18.0);
                                    if shown > 0 && icon_rect.right() > max_icons_right {
                                        let rest = format!("+{}", total - shown);
                                        frame.text(
                                            Font::ui(fonts.ui_small),
                                            (ix, fonts.ui_baseline(icon_rect, fonts.ui_small)),
                                            &rest,
                                            p.text_dim,
                                            list,
                                        );
                                        break;
                                    }
                                    let ihovered = icon_rect.contains(state.hover.0, state.hover.1);
                                    if ihovered {
                                        frame.rect_clipped(icon_rect, 4.0, p.hover, list);
                                    }
                                    let col = if s.status == SessionStatus::Running {
                                        p.warning
                                    } else if s.status == SessionStatus::Ready || ihovered {
                                        p.text
                                    } else {
                                        p.text_muted
                                    };
                                    draw_backend_glyph(
                                        frame,
                                        p,
                                        fonts,
                                        s.backend,
                                        (
                                            icon_rect.x + icon_rect.w * 0.5,
                                            icon_rect.y + icon_rect.h * 0.5,
                                        ),
                                        col,
                                        list,
                                    );
                                    push_hit(
                                        out,
                                        icon_rect,
                                        list,
                                        HitTarget::SelectSession(s.id.clone()),
                                    );
                                    ix += 20.0;
                                }
                            }
                        } else {
                            let mut sy = card.y + 30.0;
                            if !real_sessions.is_empty() {
                                for s in &real_sessions {
                                    let is_active_s = active_wt && s.active;
                                    let srow = Rect::new(
                                        card.x + 8.0,
                                        sy,
                                        (card.w - 16.0).max(20.0),
                                        24.0,
                                    );
                                    draw_thread_row(
                                        frame,
                                        p,
                                        fonts,
                                        state,
                                        out,
                                        list,
                                        srow,
                                        s,
                                        is_active_s,
                                    );
                                    sy += 26.0;
                                }
                            } else {
                                for s in &wt_sessions {
                                    let is_active_s = active_wt
                                        && state.snapshot.active_session.as_deref()
                                            == Some(s.id.as_str());
                                    let srow = Rect::new(
                                        card.x + 8.0,
                                        sy,
                                        (card.w - 16.0).max(20.0),
                                        24.0,
                                    );
                                    if srow.bottom() >= list.y && srow.y <= list.bottom() {
                                        let shover = srow.contains(state.hover.0, state.hover.1);
                                        if is_active_s || shover {
                                            frame.rect_clipped(srow, RADIUS_ROW, p.hover, list);
                                        }
                                        if s.status == SessionStatus::Running {
                                            frame.rect_clipped(
                                                Rect::new(srow.x + 6.0, srow.y + 9.0, 6.0, 6.0),
                                                3.0,
                                                p.warning,
                                                list,
                                            );
                                        } else {
                                            icons::check(
                                                frame,
                                                (srow.x + 9.0, srow.y + 12.0),
                                                8.5,
                                                p.text_dim,
                                                list,
                                            );
                                        }
                                        draw_backend_glyph(
                                            frame,
                                            p,
                                            fonts,
                                            s.backend,
                                            (srow.x + 28.0, srow.y + 12.0),
                                            if is_active_s { p.text } else { p.text_muted },
                                            list,
                                        );
                                        let show_close = shover || is_active_s;
                                        let stxt =
                                            format_relative_time(s.updated_at, state.now_secs);
                                        let stw = frame.measure(Font::ui(fonts.ui_small), &stxt);
                                        let right_pad = if show_close { 24.0 } else { 6.0 };
                                        frame.text(
                                            Font::ui(fonts.ui_small),
                                            (
                                                srow.right() - stw - right_pad,
                                                fonts.ui_baseline(srow, fonts.ui_small),
                                            ),
                                            &stxt,
                                            p.text_dim,
                                            list,
                                        );
                                        let stitle = ellipsize(
                                            frame,
                                            &s.title,
                                            fonts.ui_small,
                                            (srow.w - stw - right_pad - 44.0).max(16.0),
                                        );
                                        frame.text(
                                            Font::ui(fonts.ui_small),
                                            (
                                                srow.x + 41.0,
                                                fonts.ui_baseline(srow, fonts.ui_small),
                                            ),
                                            &stitle,
                                            if is_active_s { p.text } else { p.text_muted },
                                            list,
                                        );
                                        push_hit(
                                            out,
                                            srow,
                                            list,
                                            HitTarget::SelectSession(s.id.clone()),
                                        );
                                        if show_close {
                                            let close_rect = Rect::new(
                                                srow.right() - 20.0,
                                                srow.y + 3.0,
                                                18.0,
                                                18.0,
                                            );
                                            draw_tiny_icon(
                                                frame,
                                                p,
                                                close_rect,
                                                state.hover,
                                                list,
                                                |f, c, col, cl| {
                                                    icons::close(f, c, 7.5, col, cl);
                                                },
                                            );
                                            push_hit(
                                                out,
                                                close_rect,
                                                list,
                                                HitTarget::CloseSession(s.id.clone()),
                                            );
                                        }
                                    }
                                    sy += 26.0;
                                }
                            }
                        }
                    }
                    y += card_h + 2.0;
                }

                if let Some(pending) = state.pending_remove
                    && pending.repo == proj.root
                {
                    let card = Rect::new(list.x + pad, y + 2.0, inner_w, 52.0);
                    if card.bottom() >= list.y && card.y <= list.bottom() {
                        draw_surface(
                            frame,
                            card,
                            p.group_bg,
                            p.border.alpha(0.45),
                            RADIUS_ROW,
                            list,
                        );
                        let msg = match pending.check {
                            Some(c) => format!(
                                "Δ{} ?{} · {}",
                                c.changed,
                                c.untracked,
                                if c.merged {
                                    t!("ade-nav-wt-merged")
                                } else {
                                    t!("ade-nav-wt-unmerged")
                                }
                            ),
                            None => t!("ade-nav-wt-checking").to_owned(),
                        };
                        frame.text(
                            Font::ui(fonts.ui_small),
                            (card.x + 8.0, card.y + 17.0),
                            &msg,
                            p.text_muted,
                            list,
                        );
                        let force = pending
                            .check
                            .is_some_and(|c| c.changed > 0 || c.untracked > 0 || !c.merged);
                        let ok = Rect::new(card.x + 8.0, card.y + 26.0, 68.0, 20.0);
                        let cancel = Rect::new(ok.right() + 6.0, card.y + 26.0, 52.0, 20.0);
                        draw_pill_button(
                            frame,
                            p,
                            fonts,
                            ok,
                            if force {
                                t!("ade-common-force-remove")
                            } else {
                                t!("ade-common-remove")
                            },
                            true,
                            state.hover,
                            list,
                        );
                        draw_pill_button(
                            frame,
                            p,
                            fonts,
                            cancel,
                            t!("ade-common-cancel"),
                            false,
                            state.hover,
                            list,
                        );
                        push_hit(
                            out,
                            ok,
                            list,
                            HitTarget::ConfirmRemoveWorktree {
                                repo: pending.repo.clone(),
                                path: pending.path.clone(),
                                force,
                            },
                        );
                        push_hit(out, cancel, list, HitTarget::CancelRemoveWorktree);
                    }
                    y += 58.0;
                }

                y += 6.0;
            }
        }
    }
    *y_out = y;
    *wt_picker_anchor_out = wt_picker_anchor;
}
