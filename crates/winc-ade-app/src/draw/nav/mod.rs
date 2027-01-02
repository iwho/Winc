//! 左侧导航栏卡片绘制（顶部品牌/Inbox/搜索、Bots 分区、外部文件分区与项目分区）。

mod projects;
mod rows;

use super::*;
pub(super) use rows::*;

pub(super) fn draw_nav_card(
    frame: &mut Frame<'_>,
    p: &Palette,
    fonts: ShellFonts,
    state: &DrawState<'_>,
    out: &mut DrawOutput,
) -> Option<Rect> {
    let nav = state.layout.nav;
    let clip = nav.inset(1.0, 1.0);
    let pad = 10.0;
    let inner_w = (clip.w - pad * 2.0).max(0.0);
    let mut wt_picker_anchor = None;

    let search_text = state.search.text();
    let has_query = !search_text.is_empty();
    let show_search = state.search_open || has_query;
    let unread = state
        .snapshot
        .inbox
        .iter()
        .filter(|i| i.state == InboxState::Unread)
        .count();
    let badge_text = inbox_badge_label(unread);
    let badge_font = Font::ui(fonts.ui_small).bold();
    let badge_w = badge_text
        .as_deref()
        .map_or(0.0, |text| (frame.measure(badge_font, text) + 10.0).max(16.0));
    let top_geo = nav_top_geometry(
        nav,
        clip,
        pad,
        state.controls_left_inset,
        badge_w,
        show_search,
        has_query,
    );
    let header_clip = top_geo.header.intersect(clip);

    // 1. 顶部与中/右栏 TOP_BAR 对齐：左侧在无窗口控制按钮时展示轻量品牌标识，右侧常驻 Inbox 按钮 + 未读数字气泡。
    if let Some(brand_rect) = top_geo.brand {
        let brand_clip = brand_rect.intersect(header_clip);
        let logo_rect = Rect::new(
            brand_rect.x,
            brand_rect.y + (brand_rect.h - NAV_BRAND_LOGO_SIZE) * 0.5,
            NAV_BRAND_LOGO_SIZE,
            NAV_BRAND_LOGO_SIZE,
        );
        if brand_rect.w >= NAV_BRAND_LOGO_SIZE {
            draw_krabo_logo(frame, logo_rect, brand_clip);
        }
        let title_x = logo_rect.right() + 6.0;
        if title_x < brand_rect.right() {
            frame.text(
                Font::ui(fonts.ui).bold(),
                (title_x, fonts.ui_baseline(top_geo.header, fonts.ui)),
                crate::APP_TITLE,
                p.text,
                brand_clip,
            );
        }
    }

    let inbox_rect = top_geo.inbox;
    let inbox_active = state.view == MainView::Inbox;
    let inbox_hovered = inbox_rect.contains(state.hover.0, state.hover.1);
    if inbox_active {
        frame.rect_clipped(inbox_rect, RADIUS_ROW, p.selected_inactive, header_clip);
    } else if inbox_hovered {
        frame.rect_clipped(inbox_rect, RADIUS_ROW, p.hover, header_clip);
    }
    let inbox_fg = if inbox_active || inbox_hovered {
        p.text
    } else {
        p.text_muted
    };
    icons::bell(
        frame,
        (inbox_rect.x + 12.0, inbox_rect.y + inbox_rect.h * 0.5),
        inbox_fg,
        inbox_rect.intersect(header_clip),
    );
    if let (Some(badge_rect), Some(text)) = (top_geo.badge, badge_text.as_deref()) {
        let badge_clip = badge_rect.intersect(header_clip);
        frame.rect_clipped(badge_rect, badge_rect.h * 0.5, p.accent_fill, badge_clip);
        let tw = frame.measure(badge_font, text);
        frame.text(
            badge_font,
            (
                badge_rect.x + (badge_rect.w - tw) * 0.5,
                fonts.ui_baseline(badge_rect, fonts.ui_small),
            ),
            text,
            p.text_on_accent,
            badge_clip,
        );
    }
    push_top_hit(out, inbox_rect, HitTarget::SelectView(MainView::Inbox));

    // 按需展开的搜索框（默认收起不占高度；有查询内容时保持展开并显示清除按钮）
    if let Some(search_rect) = top_geo.search {
        let search_focused = state.focus == FocusTarget::Search;
        draw_surface(
            frame,
            search_rect,
            p.group_bg,
            if search_focused {
                p.accent.alpha(0.55)
            } else {
                p.border.alpha(0.18)
            },
            RADIUS_TAB,
            clip,
        );
        icons::magnifier(
            frame,
            (search_rect.x + 14.0, search_rect.y + search_rect.h * 0.5),
            p.text_dim,
            search_rect,
        );
        let text_clip = if has_query {
            Rect::new(
                search_rect.x,
                search_rect.y,
                (search_rect.w - 26.0).max(0.0),
                search_rect.h,
            )
        } else {
            search_rect
        };
        let s_baseline = fonts.ui_baseline(search_rect, fonts.ui);
        let sx = search_rect.x + 28.0;
        if !has_query && !(search_focused && state.ime_preedit.is_some()) {
            frame.text(
                Font::ui(fonts.ui),
                (sx, s_baseline),
                t!("ade-common-search"),
                p.text_dim,
                text_clip,
            );
            if search_focused {
                let caret = Rect::new(sx, search_rect.y + 8.0, 1.5, 14.0);
                frame.rect_clipped(caret, 0.0, p.accent, text_clip);
                out.ime_cursor = Some(caret);
            }
        } else {
            let _ = frame.text(
                Font::ui(fonts.ui),
                (sx, s_baseline),
                search_text,
                p.text,
                text_clip,
            );
            if search_focused {
                let mut cx = sx
                    + frame.measure(
                        Font::ui(fonts.ui),
                        &search_text[..state.search.caret().min(search_text.len())],
                    );
                if let Some(ime) = state.ime_preedit {
                    cx = frame.text(
                        Font::ui(fonts.ui),
                        (cx, s_baseline),
                        ime,
                        p.accent,
                        text_clip,
                    );
                }
                let caret = Rect::new(cx, search_rect.y + 8.0, 1.5, 14.0);
                frame.rect_clipped(caret, 0.0, p.accent, text_clip);
                out.ime_cursor = Some(caret);
            }
        }
        push_top_hit(out, search_rect, HitTarget::FocusSearch);
        if let Some(clear_rect) = top_geo.clear {
            draw_tiny_icon(
                frame,
                p,
                clear_rect,
                state.hover,
                search_rect,
                |f, c, col, cl| {
                    icons::close(f, c, 7.5, col, cl);
                },
            );
            push_top_hit(out, clear_rect, HitTarget::ClearSearch);
        }
    }

    // 滚动列表区
    let list = top_geo.list;
    let query = search_text.trim().to_ascii_lowercase();
    let mut y = list.y - state.nav_scroll;

    // 2. Bots 分区（收起时隐藏列表与操作按钮，同行显示 `>` 胶囊、总览入口与 Bot 圆形缩略头像）
    let delivery_pending = state
        .delivery_items
        .iter()
        .filter(|i| bot_overview::pending(i))
        .count();
    let delivery_active = state.view == MainView::Delivery;
    let draw_overview_pill =
        |frame: &mut Frame<'_>, out: &mut DrawOutput, x: f32, max_right: f32, hdr: Rect| -> f32 {
            let label = t!("ade-common-overview");
            let label_font = Font::ui(fonts.ui_small);
            let label_w = frame.measure(label_font, label);
            let badge_label = inbox_badge_label(delivery_pending);
            let badge_font = Font::ui(fonts.ui_small).bold();
            let badge_h = 14.0;
            let badge_w = badge_label
                .as_deref()
                .map_or(0.0, |text| (frame.measure(badge_font, text) + 8.0).max(badge_h));
            let pill_h = 18.0;
            let pad_x = 6.0;
            let inner_gap = if badge_w > 0.0 { 4.0 } else { 0.0 };
            let pill_w = pad_x * 2.0 + label_w + inner_gap + badge_w;
            if x + pill_w > max_right {
                return x;
            }
            let rect = Rect::new(x, hdr.y + (hdr.h - pill_h) * 0.5, pill_w, pill_h);
            let hovered = rect.contains(state.hover.0, state.hover.1);
            if delivery_active {
                frame.rect_clipped(rect, pill_h * 0.5, p.selected_inactive, list);
            } else if hovered {
                frame.rect_clipped(rect, pill_h * 0.5, p.hover, list);
            } else if badge_w > 0.0 {
                frame.rect_clipped(rect, pill_h * 0.5, p.selected_inactive.alpha(0.65), list);
            }
            let fg = if delivery_active || hovered || badge_w > 0.0 {
                p.text
            } else {
                p.text_muted
            };
            frame.text(
                label_font,
                (rect.x + pad_x, fonts.ui_baseline(rect, fonts.ui_small)),
                label,
                fg,
                list,
            );
            if let (Some(text), true) = (badge_label.as_deref(), badge_w > 0.0) {
                let badge = Rect::new(
                    rect.x + pad_x + label_w + inner_gap,
                    rect.y + (rect.h - badge_h) * 0.5,
                    badge_w,
                    badge_h,
                );
                let tw = frame.measure(badge_font, text);
                frame.rect_clipped(badge, badge_h * 0.5, p.accent_fill, list);
                frame.text(
                    badge_font,
                    (
                        badge.x + (badge.w - tw) * 0.5,
                        fonts.ui_baseline(badge, fonts.ui_small),
                    ),
                    text,
                    p.text_on_accent,
                    list,
                );
            }
            push_hit(out, rect, list, HitTarget::SelectView(MainView::Delivery));
            rect.right()
        };

    let bots_hdr = Rect::new(list.x + pad, y, inner_w, 26.0);
    if bots_hdr.bottom() + 24.0 >= list.y && bots_hdr.y <= list.bottom() {
        let title_w = frame.measure(Font::ui(fonts.ui_small).bold(), "Bots") + 6.0;
        let hdr_hovered = bots_hdr.contains(state.hover.0, state.hover.1);
        frame.text(
            Font::ui(fonts.ui_small).bold(),
            (
                bots_hdr.x + 2.0,
                fonts.ui_baseline(bots_hdr, fonts.ui_small),
            ),
            "Bots",
            if hdr_hovered { p.text } else { p.text_muted },
            list,
        );
        if state.bots_collapsed {
            // 整行点击展开 `Bots`；右侧总览胶囊与 Bot 缩略头像后注册命中，优先响应对应操作。
            push_hit(out, bots_hdr, list, HitTarget::ToggleBotsSection);
            let pill = Rect::new(bots_hdr.x + title_w + 4.0, bots_hdr.y + 3.0, 20.0, 20.0);
            frame.rect_clipped(
                pill,
                pill.h * 0.5,
                if pill.contains(state.hover.0, state.hover.1) {
                    p.hover
                } else {
                    p.selected_inactive
                },
                list,
            );
            icons::chevron(
                frame,
                (pill.x + pill.w * 0.5, pill.y + pill.h * 0.5),
                4.0,
                icons::Direction::Right,
                if hdr_hovered { p.text } else { p.text_muted },
                list,
            );

            let thumb = 22.0;
            let gap = 6.0;
            let max_x = bots_hdr.right() - 2.0;
            let overview_right =
                draw_overview_pill(frame, out, pill.right() + 6.0, max_x, bots_hdr);
            let start_x = overview_right + 8.0;
            let mut tx = start_x;
            for bot in state.bots {
                if tx + thumb > max_x {
                    break;
                }
                let tr = Rect::new(tx, bots_hdr.y + (bots_hdr.h - thumb) * 0.5, thumb, thumb);
                let is_active_bot = state.view == MainView::Session
                    && state
                        .agent_sessions
                        .iter()
                        .any(|s| s.active && s.bot_id.as_deref() == Some(bot.id.as_str()));
                let thovered = tr.contains(state.hover.0, state.hover.1);
                if is_active_bot || thovered {
                    let ring = if is_active_bot { p.text } else { p.border };
                    frame.rect_clipped(tr, thumb * 0.5, ring, list);
                } else {
                    frame.rect_clipped(tr, thumb * 0.5, p.border.alpha(0.6), list);
                }
                let inner = tr.inset(1.5, 1.5);
                draw_bot_avatar(
                    frame,
                    p,
                    fonts,
                    &bot.name,
                    bot.avatar.as_deref(),
                    bot.color,
                    inner,
                    inner.h * 0.5,
                    fonts.ui_small,
                    list,
                );
                if bot.has_repository {
                    draw_repository_badge(frame, p, tr, true, list);
                }
                if let Some(status) =
                    bot_nav_status(&bot.id, state.agent_sessions, state.unread_bots)
                {
                    let dot_color = match status {
                        BotNavStatus::Waiting => p.warning,
                        BotNavStatus::Failed => p.error,
                        BotNavStatus::Running => {
                            out.nav_animating = true;
                            p.accent
                        }
                        BotNavStatus::Completed => p.git_added,
                    };
                    let badge_outer = Rect::new(tr.right() - 6.0, tr.y - 2.0, 8.0, 8.0);
                    let badge_inner = Rect::new(badge_outer.x + 1.0, badge_outer.y + 1.0, 6.0, 6.0);
                    frame.rect_clipped(badge_outer, 4.0, p.group_bg, list);
                    frame.rect_clipped(badge_inner, 3.0, dot_color, list);
                }
                push_hit(out, tr, list, HitTarget::OpenBot(bot.id.clone()));
                tx += thumb + gap;
            }
        } else {
            const BOT_HDR_BTN_SIZE: f32 = 20.0;
            const BOT_HDR_BTN_GAP: f32 = 4.0;
            const BOT_HDR_ICON_SIZE: f32 = 13.0;
            const BOT_SYNC_SETTINGS_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.0" stroke-linecap="round" stroke-linejoin="round"><line x1="21" x2="14" y1="4" y2="4"/><line x1="10" x2="3" y1="4" y2="4"/><line x1="21" x2="12" y1="12" y2="12"/><line x1="8" x2="3" y1="12" y2="12"/><line x1="21" x2="16" y1="20" y2="20"/><line x1="12" x2="3" y1="20" y2="20"/><line x1="14" x2="14" y1="2" y2="6"/><line x1="8" x2="8" y1="10" y2="14"/><line x1="16" x2="16" y1="18" y2="22"/></svg>"#;
            const BOT_SEARCH_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.0" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="7"/><line x1="20" x2="16.2" y1="20" y2="16.2"/></svg>"#;
            const BOT_ADD_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.0" stroke-linecap="round" stroke-linejoin="round"><line x1="12" x2="12" y1="5" y2="19"/><line x1="5" x2="19" y1="12" y2="12"/></svg>"#;

            let title_rect = Rect::new(bots_hdr.x, bots_hdr.y, title_w, bots_hdr.h);
            push_hit(out, title_rect, list, HitTarget::ToggleBotsSection);

            let btn_y = bots_hdr.y + (bots_hdr.h - BOT_HDR_BTN_SIZE) * 0.5;
            let step = BOT_HDR_BTN_SIZE + BOT_HDR_BTN_GAP;

            let add_bot = Rect::new(
                bots_hdr.right() - BOT_HDR_BTN_SIZE - 2.0,
                btn_y,
                BOT_HDR_BTN_SIZE,
                BOT_HDR_BTN_SIZE,
            );
            draw_tiny_icon(frame, p, add_bot, state.hover, list, |f, c, col, cl| {
                draw_mono_svg_icon(
                    f,
                    "ade-nav-bot-add",
                    BOT_ADD_SVG,
                    c,
                    BOT_HDR_ICON_SIZE,
                    col,
                    cl,
                );
            });
            push_hit(out, add_bot, list, HitTarget::AddBot);

            let search_btn = Rect::new(add_bot.x - step, btn_y, BOT_HDR_BTN_SIZE, BOT_HDR_BTN_SIZE);
            if show_search {
                let s_hovered = search_btn.contains(state.hover.0, state.hover.1);
                frame.rect_clipped(
                    search_btn,
                    RADIUS_ROW - 1.0,
                    if s_hovered {
                        p.hover
                    } else {
                        p.selected_inactive
                    },
                    list,
                );
                draw_mono_svg_icon(
                    frame,
                    "ade-nav-bot-search",
                    BOT_SEARCH_SVG,
                    (
                        search_btn.x + search_btn.w * 0.5,
                        search_btn.y + search_btn.h * 0.5,
                    ),
                    BOT_HDR_ICON_SIZE,
                    p.text,
                    list,
                );
            } else {
                draw_tiny_icon(frame, p, search_btn, state.hover, list, |f, c, col, cl| {
                    draw_mono_svg_icon(
                        f,
                        "ade-nav-bot-search",
                        BOT_SEARCH_SVG,
                        c,
                        BOT_HDR_ICON_SIZE,
                        col,
                        cl,
                    );
                });
            }
            push_hit(out, search_btn, list, HitTarget::ToggleSearch);

            let sync_btn = Rect::new(
                search_btn.x - step,
                btn_y,
                BOT_HDR_BTN_SIZE,
                BOT_HDR_BTN_SIZE,
            );
            let overview_right =
                draw_overview_pill(frame, out, title_rect.right() + 4.0, sync_btn.x - 4.0, bots_hdr);
            draw_tiny_icon(frame, p, sync_btn, state.hover, list, |f, c, col, cl| {
                draw_mono_svg_icon(
                    f,
                    "ade-nav-bot-sync-settings",
                    BOT_SYNC_SETTINGS_SVG,
                    c,
                    BOT_HDR_ICON_SIZE,
                    col,
                    cl,
                );
            });
            push_hit(out, sync_btn, list, HitTarget::PickBotsRoot);
            // Inline hover hint: the shell has no tooltip layer, so label the icon in the header.
            if sync_btn.contains(state.hover.0, state.hover.1) {
                let hint = t!("ade-nav-bot-sync-settings");
                let hint_w = frame.measure(Font::ui(fonts.ui_small), hint) + 10.0;
                let hint_rect = Rect::new(sync_btn.x - 4.0 - hint_w, sync_btn.y, hint_w, BOT_HDR_BTN_SIZE);
                if hint_rect.x >= overview_right + 4.0 {
                    draw_surface(frame, hint_rect, p.editor_bg, p.border, 4.0, list);
                    frame.text(
                        Font::ui(fonts.ui_small),
                        (
                            hint_rect.x + 5.0,
                            fonts.ui_baseline(hint_rect, fonts.ui_small),
                        ),
                        hint,
                        p.text_muted,
                        list,
                    );
                }
            }
        }
    }
    y += 30.0;
    if !state.bots_collapsed {
        if state.bots.is_empty() {
            let hint = Rect::new(list.x + pad + 2.0, y, inner_w, TREE_ROW);
            if hint.bottom() >= list.y && hint.y <= list.bottom() {
                frame.text(
                    Font::ui(fonts.ui_small),
                    (hint.x, fonts.ui_baseline(hint, fonts.ui_small)),
                    t!("ade-nav-bots-empty"),
                    p.text_dim,
                    list,
                );
            }
            y += TREE_ROW;
        }
        for bot in state.bots {
            let bot_sessions = state
                .agent_sessions
                .iter()
                .filter(|s| s.bot_id.as_deref() == Some(bot.id.as_str()));
            let bot_match = query.is_empty()
                || bot.name.to_ascii_lowercase().contains(&query)
                || bot.preview.to_ascii_lowercase().contains(&query)
                || bot.backend.name().to_ascii_lowercase().contains(&query);
            let sessions: Vec<_> = bot_sessions
                .filter(|s| {
                    bot_match
                        || s.title.to_ascii_lowercase().contains(&query)
                        || s.backend_key.to_ascii_lowercase().contains(&query)
                })
                .collect();
            if !bot_match && sessions.is_empty() {
                continue;
            }
            let row = Rect::new(list.x + pad - 4.0, y, inner_w + 8.0, 44.0);
            if row.bottom() >= list.y && row.y <= list.bottom() {
                let hovered = row.contains(state.hover.0, state.hover.1);
                let is_active_bot = state.view == MainView::Session
                    && state
                        .agent_sessions
                        .iter()
                        .any(|s| s.active && s.bot_id.as_deref() == Some(bot.id.as_str()));
                if is_active_bot {
                    frame.rect_clipped(row, RADIUS_TAB, p.selected_inactive, list);
                } else if hovered {
                    frame.rect_clipped(row, RADIUS_TAB, p.hover, list);
                }
                // 圆角方形头像
                let avatar = Rect::new(row.x + 6.0, row.y + 6.0, 32.0, 32.0);
                draw_bot_avatar(
                    frame,
                    p,
                    fonts,
                    &bot.name,
                    bot.avatar.as_deref(),
                    bot.color,
                    avatar,
                    8.0,
                    fonts.ui,
                    list,
                );

                if bot.has_repository {
                    draw_repository_badge(frame, p, avatar, false, list);
                }
                // 右侧展开/收起箭头按钮（默认收起，点击才展开子会话列表）
                let arrow_rect = Rect::new(row.right() - 24.0, row.y + 12.0, 20.0, 20.0);
                let arrow_hovered = arrow_rect.contains(state.hover.0, state.hover.1);
                let status = bot_nav_status(&bot.id, state.agent_sessions, state.unread_bots);
                let open_count = state.open_items_by_bot.get(&bot.id).copied().unwrap_or(0);
                let mut right_reserve = 26.0;
                let mut badge_right = arrow_rect.x - 2.0;

                if let Some(status) = status {
                    let cx = badge_right - 8.0;
                    let cy = row.y + 22.0;
                    match status {
                        BotNavStatus::Waiting => {
                            frame.rect_clipped(
                                Rect::new(cx - 3.0, cy - 3.0, 6.0, 6.0),
                                3.0,
                                p.warning,
                                list,
                            );
                        }
                        BotNavStatus::Failed => {
                            frame.rect_clipped(
                                Rect::new(cx - 3.0, cy - 3.0, 6.0, 6.0),
                                3.0,
                                p.error,
                                list,
                            );
                        }
                        BotNavStatus::Running => {
                            icons::spinner(
                                frame,
                                (cx, cy),
                                4.5,
                                icons::spin_turn() * 0.5,
                                p.accent,
                                list,
                            );
                            out.nav_animating = true;
                        }
                        BotNavStatus::Completed => {
                            icons::check(frame, (cx, cy), 12.0, p.git_added, list);
                        }
                    }
                    badge_right -= 18.0;
                    right_reserve += 20.0;
                }

                if open_count > 0 {
                    let font_badge = Font::ui(fonts.ui_small).bold();
                    let label = open_count.to_string();
                    let bw = (frame.measure(font_badge, &label) + 10.0).max(18.0);
                    let badge = Rect::new(badge_right - bw, row.y + 14.0, bw, 16.0);
                    frame.rect_clipped(badge, 8.0, p.accent_fill.alpha(0.18), list);
                    let tw = frame.measure(font_badge, &label);
                    frame.text(
                        font_badge,
                        (
                            badge.x + (badge.w - tw) * 0.5,
                            fonts.ui_baseline(badge, fonts.ui_small),
                        ),
                        &label,
                        p.accent,
                        list,
                    );
                    right_reserve += bw + 4.0;
                }

                let name = ellipsize(
                    frame,
                    &bot.name,
                    fonts.ui,
                    (row.w - right_reserve - 54.0).max(20.0),
                );
                frame.text(
                    Font::ui(fonts.ui),
                    (avatar.right() + 10.0, row.y + 17.0),
                    &name,
                    p.text,
                    list,
                );
                draw_client_icon(
                    frame,
                    bot.backend.key(),
                    (avatar.right() + 16.0, row.y + 30.0),
                    11.0,
                    p.text_muted,
                    list,
                );
                let preview = ellipsize(
                    frame,
                    &bot.preview,
                    fonts.ui_small,
                    (row.w - right_reserve - 70.0).max(20.0),
                );
                frame.text(
                    Font::ui(fonts.ui_small),
                    (avatar.right() + 26.0, row.y + 34.0),
                    &preview,
                    p.text_muted,
                    list,
                );

                // 直接点击 Bot 卡片进入该 Bot 的主工作区
                push_hit(out, row, list, HitTarget::OpenBot(bot.id.clone()));

                // 箭头按钮后注册命中，优先于整卡点击；删除/重命名等操作收进右键菜单
                if arrow_hovered {
                    frame.rect_clipped(arrow_rect, RADIUS_ROW, p.hover, list);
                }
                icons::chevron(
                    frame,
                    (
                        arrow_rect.x + arrow_rect.w * 0.5,
                        arrow_rect.y + arrow_rect.h * 0.5,
                    ),
                    4.0,
                    if bot.collapsed {
                        icons::Direction::Right
                    } else {
                        icons::Direction::Down
                    },
                    if arrow_hovered || is_active_bot {
                        p.text
                    } else {
                        p.text_muted
                    },
                    list,
                );
                push_hit(out, arrow_rect, list, HitTarget::ToggleBot(bot.id.clone()));
            }
            y += 46.0;

            if !bot.collapsed || !query.is_empty() {
                for s in sessions {
                    let srow = Rect::new(row.x + 8.0, y, (row.w - 16.0).max(20.0), 24.0);
                    draw_thread_row(
                        frame,
                        p,
                        fonts,
                        state,
                        out,
                        list,
                        srow,
                        s,
                        state.view == MainView::Session && s.active,
                    );
                    y += 26.0;
                }
            }
        }
    }

    // 极淡水平分隔线（与截图一致）
    y += 8.0;
    if y >= list.y && y <= list.bottom() {
        frame.rect_clipped(
            Rect::new(list.x + 4.0, y, (list.w - 8.0).max(0.0), 1.0),
            0.0,
            p.border.alpha(0.32),
            list,
        );
    }
    y += 12.0;

    // 2.5 临时项目（外部文件）分区：仅在拖入或右键打开外部文件后出现，不写入持久化项目列表。
    if let Some(ext) = state.external_workspace {
        let active_ext = state.right_mode == crate::layout::RightPaneMode::ExternalEditor;
        let hdr = Rect::new(list.x + pad, y, inner_w, 26.0);
        if hdr.bottom() >= list.y && hdr.y <= list.bottom() {
            let hovered = hdr.contains(state.hover.0, state.hover.1);
            if active_ext {
                frame.rect_clipped(hdr, RADIUS_TAB, p.selected_inactive, list);
            } else if hovered {
                frame.rect_clipped(hdr, RADIUS_TAB, p.hover, list);
            }
            push_hit(out, hdr, list, HitTarget::SelectExternalWorkspace);

            let chev_rect = Rect::new(hdr.x + 2.0, hdr.y + 3.0, 18.0, 20.0);
            draw_tiny_icon(frame, p, chev_rect, state.hover, list, |f, c, col, cl| {
                icons::chevron(
                    f,
                    c,
                    7.0,
                    if ext.collapsed {
                        icons::Direction::Right
                    } else {
                        icons::Direction::Down
                    },
                    col,
                    cl,
                );
            });
            push_hit(out, chev_rect, list, HitTarget::ToggleExternalWorkspace);

            let badge_label = t!("ade-common-temporary");
            let badge_w = frame.measure(Font::ui(fonts.ui_small), badge_label) + 8.0;
            let close_rect = Rect::new(hdr.right() - 21.0, hdr.y + 3.0, 18.0, 20.0);
            let title_x = chev_rect.right() + 2.0;
            let max_title_w = (close_rect.x - badge_w - 10.0 - title_x).max(20.0);
            let title = ellipsize(frame, t!("ade-nav-external-files"), fonts.ui_small, max_title_w);
            let title_w = frame.measure(Font::ui(fonts.ui_small).bold(), &title);
            frame.text(
                Font::ui(fonts.ui_small).bold(),
                (title_x, fonts.ui_baseline(hdr, fonts.ui_small)),
                &title,
                if active_ext || hovered {
                    p.text
                } else {
                    p.text_muted
                },
                list,
            );
            let badge_rect = Rect::new(
                (title_x + title_w.min(max_title_w) + 6.0).min(close_rect.x - badge_w - 4.0),
                hdr.y + 5.0,
                badge_w,
                16.0,
            );
            frame.rect_clipped(badge_rect, 4.0, p.accent.alpha(0.16), list);
            frame.text(
                Font::ui(fonts.ui_small - 1.0),
                (
                    badge_rect.x + 4.0,
                    fonts.ui_baseline(badge_rect, fonts.ui_small - 1.0),
                ),
                badge_label,
                p.accent,
                list,
            );
            if hovered || active_ext {
                draw_tiny_icon(frame, p, close_rect, state.hover, list, |f, c, col, cl| {
                    icons::close(f, c, 9.0, col, cl);
                });
                push_hit(out, close_rect, list, HitTarget::CloseExternalWorkspace);
            }
        }
        y += 28.0;

        if !ext.collapsed {
            for file in &ext.files {
                let row = Rect::new(list.x + pad + 6.0, y, (inner_w - 6.0).max(20.0), 24.0);
                if row.bottom() >= list.y && row.y <= list.bottom() {
                    let row_hovered = row.contains(state.hover.0, state.hover.1);
                    let is_active_file = active_ext
                        && ext
                            .active_file
                            .as_deref()
                            .is_some_and(|a| crate::external_paths_equal(a, file));
                    if is_active_file {
                        frame.rect_clipped(row, RADIUS_TAB, p.hover, list);
                    } else if row_hovered {
                        frame.rect_clipped(row, RADIUS_TAB, p.hover.alpha(0.7), list);
                    }
                    push_hit(out, row, list, HitTarget::OpenExternalFile(file.clone()));

                    let close_btn = Rect::new(row.right() - 20.0, row.y + 3.0, 18.0, 18.0);
                    let file_name = file.file_name().map_or_else(
                        || file.display().to_string(),
                        |n| n.to_string_lossy().into_owned(),
                    );
                    let text_max = if row_hovered || is_active_file {
                        (close_btn.x - row.x - 10.0).max(20.0)
                    } else {
                        (row.w - 14.0).max(20.0)
                    };
                    let shown = ellipsize(frame, &file_name, fonts.ui_small, text_max);
                    frame.text(
                        Font::ui(fonts.ui_small),
                        (row.x + 8.0, fonts.ui_baseline(row, fonts.ui_small)),
                        &shown,
                        if is_active_file { p.text } else { p.text_muted },
                        list,
                    );
                    if row_hovered || is_active_file {
                        draw_tiny_icon(frame, p, close_btn, state.hover, list, |f, c, col, cl| {
                            icons::close(f, c, 8.0, col, cl);
                        });
                        push_hit(
                            out,
                            close_btn,
                            list,
                            HitTarget::CloseExternalFile(file.clone()),
                        );
                    }
                }
                y += 26.0;
            }
        }
        y += 6.0;
        if y >= list.y && y <= list.bottom() {
            frame.rect_clipped(
                Rect::new(list.x + 4.0, y, (list.w - 8.0).max(0.0), 1.0),
                0.0,
                p.border.alpha(0.32),
                list,
            );
        }
        y += 10.0;
    }


    projects::draw_projects_section(
        frame,
        p,
        fonts,
        state,
        out,
        list,
        pad,
        inner_w,
        &query,
        &mut y,
        &mut wt_picker_anchor,
    );
    let content_h = (y + state.nav_scroll) - list.y + 14.0;
    out.nav_max_scroll = (content_h - list.h).max(0.0);
    wt_picker_anchor
}
