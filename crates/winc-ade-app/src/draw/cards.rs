//! 收件箱卡片、Diff 卡片与底部状态栏绘制。

use super::*;

pub(super) fn draw_inbox_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    out: &mut DrawOutput,
) {
    let main = state.layout.main.inset(1.0, 1.0);
    let hdr = Rect::new(main.x, main.y, main.w, PANE_HEADER_HEIGHT.min(main.h));
    let right_inset = if state.layout.diff.is_none() {
        (state.controls_right_inset - ISLAND_MARGIN).max(8.0)
    } else {
        12.0
    };
    frame.rect(
        Rect::new(
            hdr.x + 12.0,
            hdr.bottom() - 1.0,
            (hdr.w - 24.0).max(0.0),
            1.0,
        ),
        p.border.alpha(0.28),
    );
    frame.text(
        Font::ui(fonts.ui).bold(),
        (hdr.x + 16.0, fonts.ui_baseline(hdr, fonts.ui)),
        "Inbox",
        p.text,
        hdr,
    );

    let filter_label = if state.inbox_unread_only {
        "Unread"
    } else {
        "All"
    };
    let fw = frame.measure(Font::ui(fonts.ui_small), filter_label) + 18.0;
    let filter_rect = Rect::new(
        hdr.right() - right_inset - fw,
        hdr.y + 6.0,
        fw,
        BUTTON_SMALL,
    );
    draw_pill_button(
        frame,
        p,
        fonts,
        filter_rect,
        filter_label,
        state.inbox_unread_only,
        state.hover,
        hdr,
    );
    push_top_hit(out, filter_rect, HitTarget::ToggleInboxFilter);

    let has_unread = state
        .snapshot
        .inbox
        .iter()
        .any(|i| i.state == InboxState::Unread);
    if has_unread {
        let width = frame.measure(Font::ui(fonts.ui_small), "Read all") + 18.0;
        let read_all_rect = Rect::new(
            filter_rect.x - 6.0 - width,
            filter_rect.y,
            width,
            BUTTON_SMALL,
        );
        draw_pill_button(
            frame,
            p,
            fonts,
            read_all_rect,
            "Read all",
            false,
            state.hover,
            hdr,
        );
        push_top_hit(out, read_all_rect, HitTarget::InboxMarkAllRead);
    }

    let scroll_area = Rect::new(
        main.x,
        hdr.bottom(),
        main.w,
        (main.bottom() - hdr.bottom()).max(0.0),
    );
    let mut y = scroll_area.y + 12.0 - state.main_scroll;
    let card_x = scroll_area.x + 16.0;
    let card_w = (scroll_area.w - 32.0).max(80.0);

    let items: Vec<&InboxItem> = state
        .snapshot
        .inbox
        .iter()
        .filter(|i| !state.inbox_unread_only || i.state == InboxState::Unread)
        .filter(|i| i.state != InboxState::Archived)
        .collect();

    if items.is_empty() {
        let hint = "Inbox is clear.";
        let hw = frame.measure(Font::ui(fonts.ui), hint);
        frame.text(
            Font::ui(fonts.ui),
            (
                card_x + (card_w - hw) * 0.5,
                scroll_area.y + scroll_area.h * 0.45,
            ),
            hint,
            p.text_dim,
            scroll_area,
        );
    } else {
        for item in items {
            let card = Rect::new(card_x, y, card_w, 64.0);
            if card.bottom() >= scroll_area.y && card.y <= scroll_area.bottom() {
                draw_surface(
                    frame,
                    card,
                    p.group_bg,
                    p.border.alpha(0.35),
                    RADIUS_TAB,
                    scroll_area,
                );
                let accent = match item.kind {
                    InboxKind::ApprovalPending => p.warning,
                    InboxKind::ElicitationPending
                    | InboxKind::TurnCompleted
                    | InboxKind::BotItem => p.accent,
                    InboxKind::TurnFailed => p.error,
                };
                if item.state == InboxState::Unread {
                    frame.rect_clipped(
                        Rect::new(card.x + 10.0, card.y + 16.0, 6.0, 6.0),
                        3.0,
                        accent,
                        scroll_area,
                    );
                }
                let title = ellipsize(frame, &item.title, fonts.ui, (card.w - 220.0).max(40.0));
                frame.text(
                    Font::ui(fonts.ui).bold(),
                    (card.x + 22.0, card.y + 22.0),
                    &title,
                    p.text,
                    scroll_area,
                );
                let summary = ellipsize(
                    frame,
                    &item.summary,
                    fonts.ui_small,
                    (card.w - 220.0).max(40.0),
                );
                frame.text(
                    Font::ui(fonts.ui_small),
                    (card.x + 22.0, card.y + 42.0),
                    &summary,
                    p.text_muted,
                    scroll_area,
                );

                let open_btn = Rect::new(card.right() - 196.0, card.y + 20.0, 56.0, 24.0);
                let read_btn = Rect::new(card.right() - 134.0, card.y + 20.0, 56.0, 24.0);
                let arch_btn = Rect::new(card.right() - 72.0, card.y + 20.0, 60.0, 24.0);
                draw_pill_button(
                    frame,
                    p,
                    fonts,
                    open_btn,
                    "Open",
                    false,
                    state.hover,
                    scroll_area,
                );
                draw_pill_button(
                    frame,
                    p,
                    fonts,
                    read_btn,
                    "Read",
                    false,
                    state.hover,
                    scroll_area,
                );
                draw_pill_button(
                    frame,
                    p,
                    fonts,
                    arch_btn,
                    "Archive",
                    false,
                    state.hover,
                    scroll_area,
                );
                push_hit(
                    out,
                    open_btn,
                    scroll_area,
                    HitTarget::InboxJumpSession {
                        id: item.id.clone(),
                        session_id: item.session_id.clone(),
                    },
                );
                push_hit(
                    out,
                    read_btn,
                    scroll_area,
                    HitTarget::InboxMarkRead(item.id.clone()),
                );
                push_hit(
                    out,
                    arch_btn,
                    scroll_area,
                    HitTarget::InboxArchive(item.id.clone()),
                );
            }
            y += 72.0;
        }
    }

    let content_h = (y + state.main_scroll) - scroll_area.y + 12.0;
    out.main_max_scroll = (content_h - scroll_area.h).max(0.0);
}

pub(super) fn draw_diff_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    area: Rect,
    out: &mut DrawOutput,
) {
    let inner = area.inset(1.0, 1.0);
    let hdr = Rect::new(inner.x, inner.y, inner.w, PANE_HEADER_HEIGHT.min(inner.h));
    let right_inset = (state.controls_right_inset - ISLAND_MARGIN).max(8.0);
    frame.rect(
        Rect::new(
            hdr.x + 12.0,
            hdr.bottom() - 1.0,
            (hdr.w - 24.0).max(0.0),
            1.0,
        ),
        p.border.alpha(0.28),
    );

    let base_ref = state
        .snapshot
        .diff_report
        .as_ref()
        .map_or("HEAD", |r| r.base_ref.as_str());
    frame.text(
        Font::ui(fonts.ui).bold(),
        (hdr.x + 12.0, fonts.ui_baseline(hdr, fonts.ui)),
        "Changes",
        p.text,
        hdr,
    );
    let bw = frame.measure(Font::ui(fonts.ui_small), base_ref) + 12.0;
    let badge = Rect::new(hdr.x + 74.0, hdr.y + 8.0, bw, 20.0);
    if badge.right() < hdr.right() - right_inset - 54.0 {
        frame.rect_clipped(badge, RADIUS_ROW - 1.0, p.group_bg, hdr);
        frame.text(
            Font::ui(fonts.ui_small),
            (badge.x + 6.0, fonts.ui_baseline(badge, fonts.ui_small)),
            base_ref,
            p.text_muted,
            hdr,
        );
    }

    let close_btn = Rect::new(
        hdr.right() - right_inset - BUTTON_SMALL,
        hdr.y + 6.0,
        BUTTON_SMALL,
        BUTTON_SMALL,
    );
    draw_icon_btn(frame, p, close_btn, state.hover, hdr, |f, c, col, cl| {
        icons::close(f, c, 9.0, col, cl);
    });
    push_top_hit(out, close_btn, HitTarget::ToggleDiff);

    let rf = Rect::new(
        close_btn.x - 2.0 - BUTTON_SMALL,
        hdr.y + 6.0,
        BUTTON_SMALL,
        BUTTON_SMALL,
    );
    draw_icon_btn(frame, p, rf, state.hover, hdr, |f, c, col, cl| {
        icons::refresh(f, c, col, cl);
    });
    push_top_hit(out, rf, HitTarget::RefreshDiff);

    // 文件变更列表
    let list_h = (inner.h * 0.34)
        .clamp(88.0, 210.0)
        .min((inner.h - hdr.h) * 0.5);
    let list_area = Rect::new(
        inner.x + 6.0,
        hdr.bottom() + 4.0,
        (inner.w - 12.0).max(0.0),
        list_h.max(0.0),
    );
    let mut fy = list_area.y;
    if let Some(report) = &state.snapshot.diff_report {
        if report.files.is_empty() {
            frame.text(
                Font::ui(fonts.ui_small),
                (list_area.x + 8.0, fy + 16.0),
                "Working tree clean",
                p.text_dim,
                list_area,
            );
        } else {
            for file in &report.files {
                let row = Rect::new(list_area.x, fy, list_area.w, TREE_ROW);
                if row.y > list_area.bottom() {
                    break;
                }
                let selected = state.selected_diff_file == Some(&file.full_path);
                if selected || row.contains(state.hover.0, state.hover.1) {
                    frame.rect_clipped(
                        row,
                        RADIUS_ROW,
                        if selected { p.selected } else { p.hover },
                        list_area,
                    );
                }
                let (tag, tag_col) = match file.change {
                    DiffChange::Added => ("A", p.git_added),
                    DiffChange::Modified => ("M", p.git_modified),
                    DiffChange::Deleted => ("D", p.git_deleted),
                    DiffChange::Renamed => ("R", p.git_modified),
                    DiffChange::Untracked => ("?", p.git_untracked),
                    DiffChange::Conflicted => ("!", p.git_conflict),
                };
                frame.text(
                    Font::mono(fonts.ui_small),
                    (row.x + 8.0, fonts.ui_baseline(row, fonts.ui_small)),
                    tag,
                    tag_col,
                    list_area,
                );

                let (add_txt, del_txt) = match (file.added, file.removed) {
                    (Some(a), Some(r)) => (format!("+{a}"), format!("-{r}")),
                    _ => ("bin".to_owned(), String::new()),
                };
                let del_w = if del_txt.is_empty() {
                    0.0
                } else {
                    frame.measure(Font::mono(fonts.ui_small), &del_txt) + 6.0
                };
                let add_w = frame.measure(Font::mono(fonts.ui_small), &add_txt);
                let rx = row.right() - 8.0;
                if !del_txt.is_empty() {
                    frame.text(
                        Font::mono(fonts.ui_small),
                        (rx - del_w + 6.0, fonts.ui_baseline(row, fonts.ui_small)),
                        &del_txt,
                        p.git_deleted,
                        list_area,
                    );
                }
                frame.text(
                    Font::mono(fonts.ui_small),
                    (rx - del_w - add_w, fonts.ui_baseline(row, fonts.ui_small)),
                    &add_txt,
                    p.git_added,
                    list_area,
                );

                let name = ellipsize(
                    frame,
                    &file.path,
                    fonts.ui_small,
                    (row.w - del_w - add_w - 38.0).max(20.0),
                );
                frame.text(
                    Font::ui(fonts.ui_small),
                    (row.x + 22.0, fonts.ui_baseline(row, fonts.ui_small)),
                    &name,
                    if selected { p.text } else { p.text_muted },
                    list_area,
                );
                push_hit(
                    out,
                    row,
                    list_area,
                    HitTarget::SelectDiffFile(file.full_path.clone()),
                );
                fy += TREE_ROW + 1.0;
            }
        }
    } else {
        frame.text(
            Font::ui(fonts.ui_small),
            (list_area.x + 8.0, fy + 16.0),
            "Select a project/worktree",
            p.text_dim,
            list_area,
        );
    }

    // 只读 Patch 内嵌圆角卡片
    let patch_box = Rect::new(
        inner.x + 6.0,
        list_area.bottom() + 6.0,
        (inner.w - 12.0).max(0.0),
        (inner.bottom() - list_area.bottom() - 12.0).max(0.0),
    );
    draw_surface(
        frame,
        patch_box,
        p.editor_bg,
        p.border.alpha(0.28),
        RADIUS_TAB,
        inner,
    );
    let patch_clip = patch_box.inset(1.0, 1.0);
    let mut py = patch_clip.y + 8.0 - state.diff_scroll;
    let line_h = fonts.mono_line_height.max(15.0);
    if let Some(diff) = &state.snapshot.file_diff {
        for line in diff.patch.lines() {
            if py + line_h >= patch_clip.y && py <= patch_clip.bottom() {
                let (bg, fg) = if line.starts_with('+') && !line.starts_with("+++") {
                    (Some(p.diff_added.line), p.text)
                } else if line.starts_with('-') && !line.starts_with("---") {
                    (Some(p.diff_deleted.line), p.text)
                } else if line.starts_with("@@") {
                    (Some(p.diff_modified.head), p.accent)
                } else {
                    (None, p.text_muted)
                };
                if let Some(c) = bg {
                    frame.rect_clipped(
                        Rect::new(patch_clip.x, py, patch_clip.w, line_h),
                        0.0,
                        c,
                        patch_clip,
                    );
                }
                frame.text(
                    Font::mono(fonts.code),
                    (patch_clip.x + 8.0, py + line_h - 4.0),
                    line,
                    fg,
                    patch_clip,
                );
            }
            py += line_h;
        }
        if diff.truncated {
            frame.text(
                Font::ui(fonts.ui_small),
                (patch_clip.x + 8.0, py + line_h - 4.0),
                "[truncated at 512 KiB]",
                p.warning,
                patch_clip,
            );
            py += line_h;
        }
    } else {
        frame.text(
            Font::ui(fonts.ui_small),
            (patch_clip.x + 10.0, patch_clip.y + 20.0),
            "Click a file above to preview",
            p.text_dim,
            patch_clip,
        );
    }
    let content_h = (py + state.diff_scroll) - patch_clip.y + 10.0;
    out.diff_max_scroll = (content_h - patch_clip.h).max(0.0);
}

pub(super) fn draw_status_bar(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    out: &mut DrawOutput,
) {
    let bar = state.layout.status_bar;
    let mut lx = bar.x + 10.0;

    // 左侧：设置齿轮、代理状态图标与额度条。
    let gear_rect = Rect::new(lx, bar.y + 2.0, 22.0, 22.0);
    draw_tiny_icon(frame, p, gear_rect, state.hover, bar, |f, c, col, cl| {
        icons::gear(f, c, col, cl);
    });
    out.hits.push(HitRegion {
        rect: gear_rect,
        target: HitTarget::OpenSettings,
    });
    lx = gear_rect.right() + 6.0;

    if let Some(proxy) = state.proxy {
        let proxy_rect = Rect::new(gear_rect.right() + 4.0, bar.y + 2.0, 22.0, 22.0);
        let hovered = proxy_rect.contains(state.hover.0, state.hover.1);
        if hovered {
            frame.rect_clipped(proxy_rect, RADIUS_ROW - 1.0, p.hover, bar);
        }
        let (icon_color, dot_color) = match proxy {
            ShellProxyStatus::Connected => (p.accent, Some(p.accent)),
            ShellProxyStatus::Connecting => (p.warning, Some(p.warning)),
            ShellProxyStatus::Failed => (p.error, Some(p.error)),
            ShellProxyStatus::DefaultNetwork | ShellProxyStatus::Stopped => (p.text_muted, None),
            ShellProxyStatus::Active => {
                (if hovered { p.text } else { p.text_muted }, Some(p.accent))
            }
        };
        let center = (
            proxy_rect.x + proxy_rect.w * 0.5,
            proxy_rect.y + proxy_rect.h * 0.5,
        );
        icons::globe(frame, center, 0.92, icon_color, bar);
        if let Some(dot) = dot_color {
            let dot_r = 2.5;
            let dot_rect = Rect::new(
                center.0 + 4.5 - dot_r,
                center.1 + 4.5 - dot_r,
                dot_r * 2.0,
                dot_r * 2.0,
            );
            frame.rect_clipped(dot_rect, dot_r, dot, bar);
        }
        out.proxy_status_rect = Some(proxy_rect);
        out.hits.push(HitRegion {
            rect: proxy_rect,
            target: HitTarget::ToggleProxyMenu,
        });
        lx = proxy_rect.right() + 6.0;
    }

    if !state.agent_quotas.is_empty() {
        let sep_x = lx;
        frame.rect_clipped(
            Rect::new(sep_x, bar.y + 6.0, 1.0, (bar.h - 12.0).max(0.0)),
            0.0,
            p.border.alpha(0.45),
            bar,
        );
        lx += 7.0;

        let font = Font::ui(fonts.ui_small);
        let strip_x = lx;
        let mut chip_x = lx;
        let max_strip_right = (bar.right() - 260.0).max(lx + 80.0);
        for snap in state.agent_quotas {
            let summary = compact_quota_label(snap, state.now_secs);
            let label = summary.0;
            let fg = quota_tint(p, summary.1);
            let chip_w = 18.0 + frame.measure(font, &label) + 10.0;
            if chip_x + chip_w > max_strip_right {
                break;
            }
            let chip = Rect::new(chip_x, bar.y + 3.0, chip_w, 20.0);
            let hovered = chip.contains(state.hover.0, state.hover.1);
            draw_winc_button(frame, p, chip, bar, hovered, state.quota_popover_open);
            draw_client_icon(
                frame,
                snap.backend.key(),
                (chip.x + 11.0, chip.y + chip.h * 0.5),
                12.0,
                if hovered || state.quota_popover_open {
                    p.text
                } else {
                    p.text_muted
                },
                bar,
            );
            frame.text(
                font,
                (chip.x + 21.0, fonts.ui_baseline(chip, fonts.ui_small)),
                &label,
                if hovered || state.quota_popover_open {
                    p.text
                } else {
                    fg
                },
                chip,
            );
            out.hits.push(HitRegion {
                rect: chip,
                target: HitTarget::ToggleQuotaPopover,
            });
            chip_x += chip_w + 4.0;
        }
        if chip_x > strip_x {
            out.quota_anchor_rect = Some(Rect::new(
                strip_x,
                bar.y + 3.0,
                chip_x - strip_x - 4.0,
                20.0,
            ));
            lx = chip_x;
        }
    }

    // 右侧（从右向左）：右边栏开关、底部 Git 面板开关、Git 分支状态、锁定/解锁、未读角标
    let right_clip = Rect::new(
        (lx + 6.0).min(bar.right()),
        bar.y,
        (bar.right() - (lx + 6.0)).max(0.0),
        bar.h,
    );
    let mut rx = bar.right() - 10.0;

    // 右栏原生终端入口。
    let terminal_rect = Rect::new(rx - 22.0, bar.y + 3.0, 22.0, 20.0);
    let terminal_on = state.diff_open && state.right_mode == RightPaneMode::Terminal;
    let hovered = terminal_rect.contains(state.hover.0, state.hover.1);
    draw_winc_button(frame, p, terminal_rect, right_clip, hovered, terminal_on);
    icons::terminal(
        frame,
        (terminal_rect.x + 11.0, terminal_rect.y + 10.0),
        if terminal_on || hovered {
            p.text
        } else {
            p.text_muted
        },
        right_clip,
    );
    push_hit(out, terminal_rect, right_clip, HitTarget::ToggleTerminal);
    rx = terminal_rect.x - 6.0;

    // 右边栏（文件 / 搜索 / Git 功能区）开关图标
    let panel_rect = Rect::new(rx - 22.0, bar.y + 3.0, 22.0, 20.0);
    let panel_hovered = panel_rect.contains(state.hover.0, state.hover.1);
    draw_winc_button(
        frame,
        p,
        panel_rect,
        right_clip,
        panel_hovered,
        state.diff_open,
    );
    icons::panel(
        frame,
        (
            panel_rect.x + panel_rect.w * 0.5,
            panel_rect.y + panel_rect.h * 0.5,
        ),
        true,
        if state.diff_open || panel_hovered {
            p.text
        } else {
            p.text_muted
        },
        right_clip,
    );
    push_hit(out, panel_rect, right_clip, HitTarget::ToggleDiff);
    rx = panel_rect.x - 6.0;

    // 底部 Git 日志面板开关图标
    if state.git.panel_available {
        let git_panel_rect = Rect::new(rx - 22.0, bar.y + 3.0, 22.0, 20.0);
        let hovered = git_panel_rect.contains(state.hover.0, state.hover.1);
        draw_winc_button(
            frame,
            p,
            git_panel_rect,
            right_clip,
            hovered,
            state.git.panel_open,
        );
        icons::history(
            frame,
            (
                git_panel_rect.x + git_panel_rect.w * 0.5,
                git_panel_rect.y + git_panel_rect.h * 0.5,
            ),
            if state.git.panel_open || hovered {
                p.text
            } else {
                p.text_muted
            },
            right_clip,
        );
        push_hit(out, git_panel_rect, right_clip, HitTarget::ToggleGitPanel);
        rx = git_panel_rect.x - 6.0;
    }

    // 单进程内嵌派工 IPC 开关（小圆点 + IPC，点击即时启停并持久化到 ade-state.json）
    {
        let font = Font::ui(fonts.ui_small);
        let label = "IPC";
        let pill_w = 16.0 + frame.measure(font, label) + 8.0;
        let pill = Rect::new(rx - pill_w, bar.y + 3.0, pill_w, 20.0);
        let hovered = pill.contains(state.hover.0, state.hover.1);
        draw_winc_button(frame, p, pill, right_clip, hovered, false);
        let dot_color = if state.ipc_active {
            p.accent
        } else {
            p.text_dim
        };
        frame.rect_clipped(
            Rect::new(pill.x + 7.0, pill.y + 7.0, 6.0, 6.0),
            3.0,
            dot_color,
            right_clip,
        );
        frame.text(
            font,
            (pill.x + 17.0, fonts.ui_baseline(pill, fonts.ui_small)),
            label,
            if state.ipc_active || hovered {
                p.text
            } else {
                p.text_muted
            },
            right_clip,
        );
        push_hit(out, pill, right_clip, HitTarget::ToggleIpc);
        rx = pill.x - 6.0;
    }

    // Git 分支状态按钮（分支图标 + 分支名 + 领先/落后提交数 + 进行中操作 + 下拉箭头）
    if let Some(branch) = state.git.branch.as_deref() {
        let font = Font::ui(fonts.ui_small);
        let space_w = frame.measure(font, " ");
        let behind_txt = (state.git.behind > 0).then(|| format!("↓{}", state.git.behind));
        let ahead_txt = (state.git.ahead > 0).then(|| format!("↑{}", state.git.ahead));
        let activity_txt = state.git.activity.as_deref().map(|act| format!(" · {act}"));
        let mut content_w = frame.measure(font, branch);
        if let Some(txt) = behind_txt.as_deref() {
            content_w += space_w + frame.measure(font, txt);
        }
        if let Some(txt) = ahead_txt.as_deref() {
            content_w += space_w + frame.measure(font, txt);
        }
        if let Some(txt) = activity_txt.as_deref() {
            content_w += frame.measure(font, txt);
        }
        let icon_pad_l = 18.0;
        let chevron_pad_r = 16.0;
        let branch_w = icon_pad_l + content_w + chevron_pad_r;
        let branch_rect = Rect::new(rx - branch_w, bar.y + 3.0, branch_w, 20.0);
        let hovered = branch_rect.contains(state.hover.0, state.hover.1);
        let active = state.git.branch_picker_open;
        draw_winc_button(frame, p, branch_rect, right_clip, hovered, active);
        let fg = if active || hovered {
            p.text
        } else {
            p.text_muted
        };
        let cy = branch_rect.y + branch_rect.h * 0.5;
        let base_y = fonts.ui_baseline(branch_rect, fonts.ui_small);
        icons::branch_small(frame, (branch_rect.x + 9.0, cy), fg, right_clip);
        let mut tx = branch_rect.x + icon_pad_l;
        frame.text(font, (tx, base_y), branch, fg, right_clip);
        tx += frame.measure(font, branch);
        if let Some(txt) = behind_txt.as_deref() {
            tx += space_w;
            frame.text(font, (tx, base_y), txt, p.git_modified, right_clip);
            tx += frame.measure(font, txt);
        }
        if let Some(txt) = ahead_txt.as_deref() {
            tx += space_w;
            frame.text(font, (tx, base_y), txt, p.git_added, right_clip);
            tx += frame.measure(font, txt);
        }
        if let Some(txt) = activity_txt.as_deref() {
            frame.text(font, (tx, base_y), txt, fg, right_clip);
        }
        icons::chevron(
            frame,
            (branch_rect.right() - 8.0, cy),
            5.5,
            icons::Direction::Down,
            p.text_dim,
            right_clip,
        );
        let visible_branch = branch_rect.intersect(right_clip);
        if visible_branch.w > 0.0 && visible_branch.h > 0.0 {
            out.git_branch_rect = Some(visible_branch);
            out.hits.push(HitRegion {
                rect: visible_branch,
                target: HitTarget::ToggleGitBranchPicker,
            });
        }
        rx = branch_rect.x - 6.0;
    }

    if let Some(lock) = state.editor_lock {
        let label = if lock.locked {
            t!("ade-common-locked")
        } else {
            t!("ade-common-unlocked")
        };
        let lw = frame.measure(Font::ui(fonts.ui_small), label);
        let lock_w = lw + 26.0;
        let lock_rect = Rect::new(rx - lock_w, bar.y + 3.0, lock_w, 20.0);
        let hovered = lock_rect.contains(state.hover.0, state.hover.1);
        draw_winc_button(frame, p, lock_rect, right_clip, hovered, lock.locked);
        let fg = if lock.locked || hovered {
            p.text
        } else {
            p.text_muted
        };
        icons::status_lock(
            frame,
            (lock_rect.x + 11.0, lock_rect.y + lock_rect.h * 0.5),
            !lock.locked,
            fg,
            right_clip,
        );
        frame.text(
            Font::ui(fonts.ui_small),
            (
                lock_rect.x + 20.0,
                fonts.ui_baseline(lock_rect, fonts.ui_small),
            ),
            label,
            fg,
            right_clip,
        );
        push_hit(out, lock_rect, right_clip, HitTarget::ToggleEditorLock);
    }
}
