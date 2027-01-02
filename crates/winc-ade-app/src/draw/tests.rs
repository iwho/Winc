//! `draw` 模块单元测试。

use super::*;


#[test]
fn repository_folder_svg_uses_current_color() {
    assert!(REPO_FOLDER_SVG.contains("<svg"));
    assert!(REPO_FOLDER_SVG.contains("currentColor"));
}

#[test]
fn repository_badge_scales_at_avatar_bottom_left() {
    for (compact, size, diameter, offset, icon) in [
        (false, 32.0, 14.0, 1.5, 8.5),
        (true, 22.0, 11.0, 1.0, 6.5),
    ] {
        let avatar = Rect::new(20.0, 40.0, size, size);
        let (badge, icon_size) = repository_badge_geometry(avatar, compact);
        assert_eq!((badge.w, badge.h), (diameter, diameter));
        assert_eq!(badge.x, avatar.x - offset);
        assert_eq!(badge.bottom(), avatar.bottom() + offset);
        assert_eq!(icon_size, icon);
        assert!(icon_size < badge.w);
    }
}

#[test]
fn project_badge_colors_avoid_collisions_and_skip_home() {
    let mut projects = vec![ProjectRecord {
        root: PathBuf::from("/home"),
        name: "Home".to_owned(),
        last_opened_at: 1,
        color: None,
        backend: None,
    }];
    for i in 0..10 {
        projects.push(ProjectRecord {
            root: PathBuf::from(format!("/repo/proj-{i}")),
            name: format!("proj-{i}"),
            last_opened_at: i as u64,
            color: None,
            backend: None,
        });
    }
    let slots = resolve_project_badge_colors(&projects, 10);
    assert_eq!(slots.len(), 11);
    let mut seen = BTreeSet::new();
    for &slot in &slots[1..] {
        assert!(slot < 10);
        assert!(seen.insert(slot), "duplicate project badge slot {slot}");
    }
    assert_eq!(seen.len(), 10);
}

#[test]
fn project_badge_colors_preserve_explicit_slot() {
    let projects = vec![
        ProjectRecord {
            root: PathBuf::from("/repo/a"),
            name: "alpha".to_owned(),
            last_opened_at: 1,
            color: Some(7),
            backend: None,
        },
        ProjectRecord {
            root: PathBuf::from("/repo/b"),
            name: "beta".to_owned(),
            last_opened_at: 2,
            color: None,
            backend: None,
        },
    ];
    let slots = resolve_project_badge_colors(&projects, 10);
    assert_eq!(slots[0], 7);
    assert_ne!(slots[1], 7);
}

#[test]
fn client_picker_popover_stays_inside_nav_and_flips_up_near_bottom() {
    let nav = Rect::new(6.0, 6.0, 220.0, 400.0);
    // 锚点靠近右侧中部：向右对齐展开在下方且不越出 nav 右边界。
    let mid_anchor = Rect::new(196.0, 120.0, 18.0, 18.0);
    let mid_pop = client_picker_popover_rect(mid_anchor, nav, true, 4);
    assert!(mid_pop.x >= nav.x + 4.0);
    assert!(mid_pop.right() <= nav.right() - 6.0 + 0.01);
    assert!(mid_pop.y >= mid_anchor.bottom());
    assert!(mid_pop.bottom() <= nav.bottom() - 4.0 + 0.01);

    // 锚点靠近底部：自动向上翻转，不越出 nav 底边界。
    let bottom_anchor = Rect::new(196.0, 370.0, 18.0, 18.0);
    let bottom_pop = client_picker_popover_rect(bottom_anchor, nav, true, 4);
    assert!(bottom_pop.x >= nav.x + 4.0);
    assert!(bottom_pop.right() <= nav.right() - 6.0 + 0.01);
    assert!(bottom_pop.bottom() <= bottom_anchor.y);
    assert!(bottom_pop.y >= nav.y + 4.0);
}

#[test]
fn bot_modal_height_fits_three_line_prompt_and_bottom_buttons() {
    let fonts = ShellFonts {
        ui: 13.0,
        ui_small: 12.0,
        code: 13.0,
        ui_ascent: 14.0,
        ui_descent: 4.0,
        ui_line_height: 19.0,
        ui_cap_height: 10.0,
        mono_line_height: 19.0,
    };
    let prompt_h = bot_modal_prompt_height(fonts);
    let line_h = bot_modal_prompt_line_height(fonts);
    assert!(prompt_h >= 3.0 * line_h + 12.0);

    let modal_h = bot_modal_height(prompt_h);
    let actions_bottom = BOT_MODAL_TOP_PAD
        + BOT_MODAL_HEADER_STEP
        + BOT_MODAL_NAME_STEP
        + BOT_MODAL_AVATAR_STEP
        + BOT_MODAL_COLOR_STEP
        + BOT_MODAL_CLIENT_STEP
        + BOT_MODAL_PROMPT_LABEL_STEP
        + prompt_h
        + BOT_MODAL_PROMPT_GAP
        + BOT_MODAL_DIR_STEP
        + BOT_MODAL_MEMORY_STEP
        + BOT_MODAL_ACTIONS_H;
    assert!((modal_h - actions_bottom - BOT_MODAL_BOTTOM_PAD).abs() < 0.01);
    assert!(modal_h > 438.0);
}

#[test]
fn same_path_handles_slashes_and_case() {
    assert!(same_path(
        Path::new("G:/code/Winc.worktrees/ade-fix"),
        Path::new("G:\\code\\Winc.worktrees\\ade-fix\\")
    ));
    #[cfg(windows)]
    assert!(same_path(
        Path::new("g:\\code\\winc.worktrees\\ade-fix"),
        Path::new("G:/code/Winc.worktrees/ADE-FIX")
    ));
    assert!(!same_path(
        Path::new("G:/code/Winc.worktrees/ade-fix-1"),
        Path::new("G:/code/Winc.worktrees/ade-fix-2")
    ));
}

#[test]
fn nav_top_geometry_keeps_inbox_pinned_and_collapses_search() {
    for width in [1280.0, 740.0] {
        let layout = AdeLayout::compute(Rect::new(0.0, 0.0, width, 700.0), true);
        let clip = layout.nav.inset(1.0, 1.0);
        for controls_left_inset in [0.0, 80.0] {
            for badge_w in [0.0, 22.0] {
                let collapsed = nav_top_geometry(
                    layout.nav,
                    clip,
                    10.0,
                    controls_left_inset,
                    badge_w,
                    false,
                    false,
                );
                assert_eq!(collapsed.header.y, layout.nav.y);
                assert_eq!(collapsed.header.h, TOP_BAR);
                assert!(collapsed.inbox.y < DRAG_STRIP_HEIGHT);
                assert!(collapsed.inbox.bottom() <= collapsed.header.bottom());
                if controls_left_inset == 0.0 {
                    let brand = collapsed.brand.expect("brand should show without left controls");
                    assert!(brand.right() <= collapsed.inbox.x);
                } else {
                    assert!(collapsed.brand.is_none());
                    assert!(collapsed.inbox.x >= controls_left_inset);
                }
                if badge_w == 0.0 {
                    assert!(collapsed.badge.is_none());
                    assert_eq!(collapsed.inbox.w, BUTTON_SMALL);
                } else {
                    let badge = collapsed.badge.expect("badge should fit in inbox button");
                    assert!(badge.x >= collapsed.inbox.x);
                    assert!(badge.right() <= collapsed.inbox.right());
                }
                assert!(collapsed.search.is_none());
                assert!(collapsed.clear.is_none());
                assert_eq!(collapsed.list.y, collapsed.header.bottom() + 6.0);

                let expanded_empty = nav_top_geometry(
                    layout.nav,
                    clip,
                    10.0,
                    controls_left_inset,
                    badge_w,
                    true,
                    false,
                );
                let search_rect = expanded_empty.search.expect("search should be visible");
                assert_eq!(expanded_empty.inbox, collapsed.inbox);
                assert_eq!(expanded_empty.badge, collapsed.badge);
                assert!(expanded_empty.clear.is_none());
                assert!(search_rect.y >= expanded_empty.header.bottom());
                assert_eq!(expanded_empty.list.y, search_rect.bottom() + 8.0);
                assert!(expanded_empty.list.y > collapsed.list.y);

                let expanded_query = nav_top_geometry(
                    layout.nav,
                    clip,
                    10.0,
                    controls_left_inset,
                    badge_w,
                    true,
                    true,
                );
                let clear_rect = expanded_query
                    .clear
                    .expect("clear button should be visible");
                assert!(clear_rect.x >= search_rect.x);
                assert!(clear_rect.right() <= search_rect.right());
                assert!(clear_rect.y >= search_rect.y);
                assert!(clear_rect.bottom() <= search_rect.bottom());
            }
        }
    }
    assert_eq!(inbox_badge_label(0), None);
    assert_eq!(inbox_badge_label(7).as_deref(), Some("7"));
    assert_eq!(inbox_badge_label(99).as_deref(), Some("99"));
    assert_eq!(inbox_badge_label(100).as_deref(), Some("99+"));
}

#[test]
fn compact_quota_label_scopes_multigroup_and_ignores_expired_zero() {
    use winc_ade_runtime::{AgentQuotaSnapshot, QuotaBucket, format_countdown};
    let now = 1_700_000_000;

    // 1) Antigravity 双组：Gemini 可用（周 27%、5h 39%），Claude/GPT 的 5h 已耗尽 → 底部优先显示 Gemini 的 5h 额度 39%。
    let gemini_week_reset = now + 86_400;
    let gemini_5h_reset = now + 3_600;
    let snap_multi = AgentQuotaSnapshot {
        backend: Backend::Antigravity,
        tier: None,
        buckets: vec![
            QuotaBucket {
                group: "Gemini Models".to_owned(),
                label: "周".to_owned(),
                window_minutes: 10_080,
                remaining_pct: 27.0,
                resets_at: Some(gemini_week_reset),
                note: None,
            },
            QuotaBucket {
                group: "Gemini Models".to_owned(),
                label: "5h".to_owned(),
                window_minutes: 300,
                remaining_pct: 39.0,
                resets_at: Some(gemini_5h_reset),
                note: None,
            },
            QuotaBucket {
                group: "Claude and GPT models".to_owned(),
                label: "周".to_owned(),
                window_minutes: 10_080,
                remaining_pct: 50.0,
                resets_at: Some(now + 86_400),
                note: None,
            },
            QuotaBucket {
                group: "Claude and GPT models".to_owned(),
                label: "5h".to_owned(),
                window_minutes: 300,
                remaining_pct: 0.0,
                resets_at: Some(now + 2 * 3_600 + 18 * 60),
                note: None,
            },
        ],
        updated_at: now,
        error: None,
    };
    let (label, pct) = compact_quota_label(&snap_multi, now);
    assert_eq!(pct, Some(39.0));
    assert_eq!(
        label,
        format!("39% {}", format_countdown(gemini_5h_reset, now))
    );

    // 2) 双组全部耗尽：组内取最晚重置时间，跨组取最早恢复时间。
    let group_a_5h = now + 2 * 3_600;
    let group_a_week = now + 10 * 3_600;
    let group_b_5h = now + 4 * 3_600;
    let snap_all_exhausted = AgentQuotaSnapshot {
        backend: Backend::Antigravity,
        tier: None,
        buckets: vec![
            QuotaBucket {
                group: "Gemini Models".to_owned(),
                label: "5h".to_owned(),
                window_minutes: 300,
                remaining_pct: 0.0,
                resets_at: Some(group_a_5h),
                note: None,
            },
            QuotaBucket {
                group: "Gemini Models".to_owned(),
                label: "周".to_owned(),
                window_minutes: 10_080,
                remaining_pct: 0.0,
                resets_at: Some(group_a_week),
                note: None,
            },
            QuotaBucket {
                group: "Claude and GPT models".to_owned(),
                label: "5h".to_owned(),
                window_minutes: 300,
                remaining_pct: 0.0,
                resets_at: Some(group_b_5h),
                note: None,
            },
        ],
        updated_at: now,
        error: None,
    };
    let (label, pct) = compact_quota_label(&snap_all_exhausted, now);
    assert_eq!(pct, Some(0.0));
    assert_eq!(label, format!("0% {}", format_countdown(group_b_5h, now)));

    // 3) 单组 0% 但 resets_at <= now（已过期）→ 回落到未过期窗口或“已连接”。
    let snap_expired_only = AgentQuotaSnapshot {
        backend: Backend::Codex,
        tier: None,
        buckets: vec![QuotaBucket {
            group: "Codex".to_owned(),
            label: "5h".to_owned(),
            window_minutes: 300,
            remaining_pct: 0.0,
            resets_at: Some(now),
            note: None,
        }],
        updated_at: now,
        error: None,
    };
    assert_eq!(
        compact_quota_label(&snap_expired_only, now),
        ("已连接".to_owned(), None)
    );

    let valid_reset = now + 7_200;
    let snap_expired_with_valid = AgentQuotaSnapshot {
        backend: Backend::Codex,
        tier: None,
        buckets: vec![
            QuotaBucket {
                group: "Codex".to_owned(),
                label: "5h".to_owned(),
                window_minutes: 300,
                remaining_pct: 0.0,
                resets_at: Some(now - 10),
                note: None,
            },
            QuotaBucket {
                group: "Codex".to_owned(),
                label: "周".to_owned(),
                window_minutes: 10_080,
                remaining_pct: 42.0,
                resets_at: Some(valid_reset),
                note: None,
            },
        ],
        updated_at: now,
        error: None,
    };
    let (label, pct) = compact_quota_label(&snap_expired_with_valid, now);
    assert_eq!(pct, Some(42.0));
    assert_eq!(label, format!("42% {}", format_countdown(valid_reset, now)));
}

#[test]
fn bot_nav_status_respects_priority() {
    let make =
        |bot_id: Option<&str>, waiting: bool, failed: bool, running: bool| ShellAgentSession {
            worktree: PathBuf::from("shared"),
            bot_id: bot_id.map(str::to_owned),
            dispatch_id: None,
            backend_key: "codex",
            id: "s".into(),
            title: String::new(),
            active: false,
            selected_in_worktree: false,
            running,
            waiting,
            failed,
            error_code: None,
            retry_at: None,
            order: 0,
            completed_at: None,
        };
    let empty = BTreeSet::new();
    let mut unread = BTreeSet::new();
    unread.insert("bot-1");

    // 无会话且未读为空 -> None
    assert_eq!(bot_nav_status("bot-1", &[], &empty), None);
    // 其他 bot 的会话不影响当前 bot
    assert_eq!(
        bot_nav_status("bot-1", &[make(Some("bot-2"), true, true, true)], &empty),
        None
    );
    // completed
    assert_eq!(
        bot_nav_status("bot-1", &[], &unread),
        Some(BotNavStatus::Completed)
    );
    // running > completed
    assert_eq!(
        bot_nav_status("bot-1", &[make(Some("bot-1"), false, false, true)], &unread),
        Some(BotNavStatus::Running)
    );
    // failed > running > completed
    assert_eq!(
        bot_nav_status(
            "bot-1",
            &[
                make(Some("bot-1"), false, false, true),
                make(Some("bot-1"), false, true, false),
            ],
            &unread,
        ),
        Some(BotNavStatus::Failed)
    );
    // waiting > failed > running > completed
    assert_eq!(
        bot_nav_status(
            "bot-1",
            &[
                make(Some("bot-1"), false, true, true),
                make(Some("bot-1"), true, false, false),
            ],
            &unread,
        ),
        Some(BotNavStatus::Waiting)
    );
}

#[test]
fn welcome_brand_copy_matches_krabo_spec() {
    assert_eq!(WELCOME_BRAND_TITLE, "Krabo");
    assert_eq!(welcome_brand_tagline(), "一个人，一支 AI 研发团队");
    assert_eq!(
        welcome_hint(),
        "点击左侧工作区自动打开默认会话，或点击顶部 + 选择客户端新建"
    );
}

#[test]
fn welcome_layout_adapts_wide_and_narrow_panes() {
    let fonts = ShellFonts::default();

    // 宽屏：双按钮并排且居中在主体区内。
    let wide = Rect::new(260.0, 36.0, 980.0, 720.0);
    let wl_wide = compute_welcome_layout(wide, fonts, 1, 1);
    assert!(!wl_wide.stacked_buttons);
    assert_eq!(wl_wide.logo.w, 64.0);
    assert!(wl_wide.logo.y >= wide.y);
    assert!(wl_wide.add_project.x >= wide.x);
    assert!(wl_wide.new_session.right() <= wide.right());
    assert!(wl_wide.new_session.bottom() <= wide.bottom());
    assert!((wl_wide.add_project.y - wl_wide.new_session.y).abs() < 0.01);
    assert!(wl_wide.add_project.right() < wl_wide.new_session.x);
    assert!(wl_wide.logo.bottom() < wl_wide.title_row.y);
    assert!(wl_wide.title_row.bottom() < wl_wide.tagline_y);
    assert!(wl_wide.tagline_y < wl_wide.hint_y);
    assert!(wl_wide.hint_y < wl_wide.add_project.y);

    // 极窄面板：双按钮自动纵向堆叠，且所有元素均不越界、不重叠。
    let narrow = Rect::new(10.0, 36.0, 190.0, 420.0);
    let wl_narrow = compute_welcome_layout(narrow, fonts, 2, 3);
    assert!(wl_narrow.stacked_buttons);
    assert!(wl_narrow.logo.w <= 40.0);
    assert!(wl_narrow.logo.x >= narrow.x && wl_narrow.logo.right() <= narrow.right());
    assert!(wl_narrow.add_project.x >= narrow.x);
    assert!(wl_narrow.add_project.right() <= narrow.right());
    assert!(wl_narrow.new_session.x >= narrow.x);
    assert!(wl_narrow.new_session.right() <= narrow.right());
    assert!(wl_narrow.add_project.bottom() < wl_narrow.new_session.y);
    assert!(wl_narrow.new_session.bottom() <= narrow.bottom());

    // 超矮面板：起点夹紧到 body.y 下方，不会侵入顶部标签栏。
    let short = Rect::new(0.0, 36.0, 600.0, 140.0);
    let wl_short = compute_welcome_layout(short, fonts, 1, 1);
    assert!(wl_short.logo.y >= short.y);
}

#[test]
fn krabo_logo_matches_icon_svg_geometry_and_colors() {
    let size = 128.0_f32;
    let bg = Color::hex(0xFFFFFF);
    let mut renderer = cpui_render::Renderer::offscreen(size, size, 1.0, bg).unwrap();
    let rect = Rect::new(0.0, 0.0, size, size);
    renderer.draw(|frame| draw_krabo_logo(frame, rect, rect));
    let snapshot = renderer.snapshot().expect("offscreen snapshot");
    let px = |svg_x: f32, svg_y: f32| -> [u8; 3] {
        let x = (svg_x * size / KRABO_ICON_VIEWBOX).round() as usize;
        let y = (svg_y * size / KRABO_ICON_VIEWBOX).round() as usize;
        let p = snapshot.pixels[y * snapshot.width as usize + x];
        [((p >> 16) & 0xFF) as u8, ((p >> 8) & 0xFF) as u8, (p & 0xFF) as u8]
    };
    let near = |got: [u8; 3], want: [u8; 3]| {
        got.iter()
            .zip(want)
            .all(|(a, b)| a.abs_diff(b) <= 6)
    };
    let coral = [0xFD, 0x55, 0x41];
    let ink = [0x06, 0x0D, 0x30];
    let white = [0xFF, 0xFF, 0xFF];

    // 外部圆角留白应保持背景色。
    assert!(near(px(20.0, 20.0), white), "outer corner should stay bg");
    // 圆角珊瑚底块。
    assert!(near(px(512.0, 160.0), coral), "tile top should be coral");
    assert!(near(px(512.0, 864.0), coral), "tile bottom should be coral");
    // 左/右圆角尖括号与双胶囊眼应为深海军蓝 #060D30。
    assert!(near(px(181.0, 512.0), ink), "left bracket apex should be ink");
    assert!(near(px(843.0, 512.0), ink), "right bracket apex should be ink");
    assert!(near(px(440.5, 512.0), ink), "left capsule eye should be ink");
    assert!(near(px(583.5, 512.0), ink), "right capsule eye should be ink");
    // 双眼之间与括号和眼之间应透出珊瑚底色。
    assert!(near(px(512.0, 512.0), coral), "gap between eyes should be coral");
    assert!(near(px(330.0, 512.0), coral), "gap beside left eye should be coral");
}

#[test]
fn welcome_screen_renders_in_dark_and_light_across_widths() {
    let fonts = ShellFonts::default();
    for (name, palette) in [("dark", &winc_theme::DARK), ("light", &winc_theme::LIGHT)] {
        for (w, h) in [(1280.0_f32, 800.0_f32), (740.0, 600.0), (420.0, 480.0)] {
            let mut renderer =
                cpui_render::Renderer::offscreen(w, h, 1.0, palette.frame_bg).unwrap();
            let bounds = Rect::new(0.0, 0.0, w, h);
            let layout = AdeLayout::compute(bounds, false);
            let body = Rect::new(
                layout.main.x + 1.0,
                layout.main.y + 1.0 + PANE_HEADER_HEIGHT.min(layout.main.h - 2.0),
                (layout.main.w - 2.0).max(0.0),
                (layout.main.h - 2.0 - PANE_HEADER_HEIGHT.min(layout.main.h - 2.0)).max(0.0),
            );
            let mut out = DrawOutput::default();
            renderer.draw(|frame| {
                frame.rect(layout.main, palette.editor_bg);
                draw_welcome_state(frame, palette, fonts, body, (-1.0, -1.0), &mut out);
            });
            let add_btn = out
                .hits
                .iter()
                .find(|hit| matches!(hit.target, HitTarget::AddProject))
                .unwrap_or_else(|| panic!("{name} {w}x{h} missing AddProject hit"))
                .rect;
            let session_btn = out
                .hits
                .iter()
                .find(|hit| matches!(hit.target, HitTarget::ToggleClientPicker))
                .unwrap_or_else(|| panic!("{name} {w}x{h} missing ToggleClientPicker hit"))
                .rect;
            assert!(
                add_btn.x >= body.x && add_btn.right() <= body.right(),
                "{name} {w}x{h} add_btn overflow: {add_btn:?} vs {body:?}"
            );
            assert!(
                session_btn.x >= body.x && session_btn.right() <= body.right(),
                "{name} {w}x{h} session_btn overflow: {session_btn:?} vs {body:?}"
            );
            assert!(
                add_btn.intersect(session_btn).w <= 0.0
                    || add_btn.intersect(session_btn).h <= 0.0,
                "{name} {w}x{h} welcome buttons should not overlap"
            );
            let snapshot = renderer.snapshot().expect("offscreen snapshot");
            let coral_pixels = snapshot
                .pixels
                .iter()
                .filter(|&&p| {
                    let r = ((p >> 16) & 0xFF) as u8;
                    let g = ((p >> 8) & 0xFF) as u8;
                    let b = (p & 0xFF) as u8;
                    r.abs_diff(0xFD) <= 8 && g.abs_diff(0x55) <= 8 && b.abs_diff(0x41) <= 8
                })
                .count();
            assert!(
                coral_pixels > 100,
                "{name} {w}x{h} should render visible Krabo 01 coral logo (got {coral_pixels})"
            );
        }
    }
}

#[test]
fn worktree_header_status_respects_priority() {
    let make = |waiting: bool, failed: bool, running: bool| ShellAgentSession {
        worktree: PathBuf::from("shared"),
        bot_id: None,
        dispatch_id: None,
        backend_key: "codex",
        id: "s".into(),
        title: String::new(),
        active: false,
        selected_in_worktree: false,
        running,
        waiting,
        failed,
        error_code: None,
        retry_at: None,
        order: 0,
        completed_at: None,
    };
    let idle = make(false, false, false);
    let running = make(false, false, true);
    let failed = make(false, true, false);
    let waiting = make(true, false, false);
    assert_eq!(worktree_header_status(&[], false, false), None);
    assert_eq!(
        worktree_header_status(&[], false, true),
        Some(BotNavStatus::Completed)
    );
    assert_eq!(worktree_header_status(&[&idle], false, false), None);
    for completed in [false, true] {
        assert_eq!(
            worktree_header_status(&[], true, completed),
            Some(BotNavStatus::Running)
        );
        assert_eq!(
            worktree_header_status(&[&running], false, completed),
            Some(BotNavStatus::Running)
        );
        for fallback_running in [false, true] {
            assert_eq!(
                worktree_header_status(&[&running, &failed], fallback_running, completed),
                Some(BotNavStatus::Failed)
            );
            assert_eq!(
                worktree_header_status(
                    &[&running, &failed, &waiting],
                    fallback_running,
                    completed,
                ),
                Some(BotNavStatus::Waiting)
            );
        }
    }
}
