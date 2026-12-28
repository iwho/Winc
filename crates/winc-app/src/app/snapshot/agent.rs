//! Interactions with the native Codex panel and its existing IME pipeline.

use super::*;
use winit::event::Ime;

fn codex_button(app: &App) -> Option<(f32, f32)> {
    app.hits.status.iter().find_map(|&(rect, item)| {
        (item == StatusItem::Agent).then_some((rect.x + rect.w / 2.0, rect.y + rect.h / 2.0))
    })
}

#[test]
fn agent_panel_is_lazy_and_uses_the_multiline_input_pipeline() {
    let mut app = blank_app(false);
    assert!(app.agent.is_none());
    let editor_width = app.layout.editor.w;
    paint(&mut app);
    let button = codex_button(&app).unwrap();
    assert!(app.layout.status.contains(button.0, button.1));
    assert!(app.agent.is_none());
    click(&mut app, button);
    assert_eq!(app.focus, Focus::Agent);
    let panel = app.agent.as_ref().unwrap();
    assert!(panel.standalone);
    assert!(app.agent_matches_workspace(panel));
    assert!(panel.attachments.is_empty());
    assert!(app.editor.workspace.is_none());
    assert!(app.editor.active().is_none());
    assert!(app.layout.editor.w < editor_width);
    assert!(app.layout.editor.right() < app.agent_rects().body.x);

    app.on_ime(Ime::Preedit("ni".into(), Some((0, 2))));
    app.on_ime(Ime::Commit("你好".into()));
    app.edit_field(|field| field.insert("\n第二行"));
    assert_eq!(app.agent.as_ref().unwrap().field.text(), "你好\n第二行");

    let before = app.agent_rects().body.w;
    let divider = app.agent_rects().divider;
    let edge = (divider.x + divider.w / 2.0, divider.y + 30.0);
    app.on_mouse_move(edge.0, edge.1);
    paint(&mut app);
    assert!(near(pixel(&app, edge), app.palette.frame_bg));

    assert!(app.agent_click(divider.x + 2.0, divider.y + 30.0));
    app.on_mouse_move(divider.x - 500.0, divider.y + 30.0);
    app.on_mouse_up(MouseButton::Left);
    let widened = app.agent_rects().body.w;
    assert!(widened > before);

    let divider = app.agent_rects().divider;
    assert!(app.agent_click(divider.x + 2.0, divider.y + 30.0));
    app.on_mouse_move(divider.x + 50.0, divider.y + 30.0);
    app.on_mouse_up(MouseButton::Left);
    let narrowed = app.agent_rects().body.w;
    assert!(narrowed < widened);

    paint(&mut app);
    assert_eq!(codex_button(&app), Some(button));
    click(&mut app, button);
    assert_eq!(app.focus, Focus::Editor);
    assert_eq!(app.layout.editor.w, editor_width);
    assert_eq!(app.agent.as_ref().unwrap().field.text(), "你好\n第二行");

    click(&mut app, button);
    assert_eq!(app.agent_rects().body.w, narrowed);
}

#[test]
fn agent_configuration_hides_the_entry_point() {
    let mut app = blank_app(false);
    app.config.agent_enabled = Some(false);
    paint(&mut app);
    assert!(codex_button(&app).is_none());
    app.toggle_agent();
    assert!(app.agent.is_none());
}

#[test]
fn the_open_agent_sidebar_temporarily_locks_editing_and_file_changes() {
    let dir = sample_folder("agent-review-lock");
    let path = dir.join("src/main.rs");
    let other = dir.join("Cargo.toml");
    let mut app = blank_app(false);
    app.editor.open_folder(&dir).unwrap();
    let index = app.editor.open(&path);
    app.editor.active = Some(index);
    app.relayout();
    let before = app
        .editor
        .active()
        .unwrap()
        .text()
        .rope()
        .unwrap()
        .to_string();
    assert!(app.editor.active().unwrap().readonly_reason().is_none());

    app.toggle_agent();
    assert!(app.agent_guard_active());
    assert_eq!(
        app.editor.active().unwrap().readonly_reason(),
        Some(winc_i18n::t!("editor-readonly-all"))
    );

    // 编辑器的所有修改入口都沿用现有只读保护。
    app.focus = Focus::Editor;
    app.run(Command::Insert("x".into()));
    assert_eq!(
        app.editor
            .active()
            .unwrap()
            .text()
            .rope()
            .unwrap()
            .to_string(),
        before
    );

    // 文件树删除也在这里被拦截，而不是只把文档设为不可编辑。
    app.ask_delete_all(vec![other.clone()], false);
    assert!(other.exists());

    // 审阅锁开启期间新打开的标签也保持只读。
    let future = app.editor.open(&dir.join("short.rs"));
    app.editor.active = Some(future);
    app.relayout();
    assert_eq!(
        app.editor.active().unwrap().readonly_reason(),
        Some(winc_i18n::t!("editor-readonly-all"))
    );

    // 临时锁不写进会话；关闭侧边栏后恢复原编辑状态。
    app.save_session();
    let session = app.state.last_session().cloned().unwrap();
    assert!(session.readonly.is_empty() && !session.readonly_all);
    app.toggle_agent();
    assert!(!app.agent_guard_active());
    assert!(!app.editor.all_locked());
    app.focus = Focus::Editor;
    app.run(Command::Insert("x".into()));
    assert_ne!(
        app.editor
            .active()
            .unwrap()
            .text()
            .rope()
            .unwrap()
            .to_string(),
        before
    );

    // 也可以在配置里关闭自动审阅锁。
    app.config.agent_read_only_while_open = Some(false);
    app.toggle_agent();
    assert!(!app.agent_guard_active());

    app.toggle_agent();
    app.editor.set_all_locked(true);
    app.config.agent_read_only_while_open = Some(true);
    app.toggle_agent();
    assert!(app.agent_guard_active());
    app.toggle_agent();
    assert!(!app.agent_guard_active() && app.editor.all_locked());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hiding_the_agent_panel_releases_the_review_lock() {
    let dir = sample_folder("agent-guard-hidden");
    let path = dir.join("src/main.rs");
    let mut app = blank_app(false);
    app.editor.open_folder(&dir).unwrap();
    let index = app.editor.open(&path);
    app.editor.active = Some(index);
    app.relayout();
    app.toggle_agent();
    assert!(app.agent_guard_active());
    assert!(app.editor.active().unwrap().readonly_reason().is_some());

    // 关掉 Agent 模块后侧边栏不再画出，审阅锁随之解除，文件恢复可写。
    app.config.agent_enabled = Some(false);
    app.relayout();
    assert!(!app.agent_guard_active());
    assert!(!app.editor.all_locked());
    app.run(Command::Insert("x".into()));
    assert!(app.editor.active().unwrap().is_dirty());

    // 重新打开 Agent 模块，侧边栏再次显示，审阅锁也重新生效。
    app.config.agent_enabled = Some(true);
    app.relayout();
    assert!(app.agent_guard_active());
    assert!(app.editor.active().unwrap().readonly_reason().is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn agent_entry_tooltip_uses_the_agent_panel_name() {
    let mut app = blank_app(false);
    app.pointer.cursor_inside = true;
    paint(&mut app);
    let button = codex_button(&app).unwrap();

    let tooltip = |app: &mut App| {
        app.on_mouse_move(button.0, button.1);
        crate::view::tooltip::tooltip_for_test(app).unwrap().1
    };
    let open = winc_i18n::t!("agent-toggle-open").to_owned();
    assert!(tooltip(&mut app).starts_with(&open));
    if std::env::var_os("WINC_SNAPSHOT_DIR").is_some() {
        shoot(&mut app, "agent-entry-tooltip");
    }

    app.toggle_agent();
    app.agent.as_mut().unwrap().backend = winc_agent::Backend::Claude;
    paint(&mut app);
    let close = winc_i18n::t!("agent-toggle-close").to_owned();
    assert!(tooltip(&mut app).starts_with(&close));
}

#[test]
fn agent_panel_and_actions_have_rounded_corners() {
    use crate::app::agent::{Connection, Hit};

    let mut app = blank_app(false);
    app.window.controls = true;
    app.pointer.cursor_inside = true;
    paint(&mut app);
    let entry = codex_button(&app).unwrap();
    app.toggle_agent();
    app.on_mouse_move(entry.0, entry.1);
    paint(&mut app);

    let entry_rect = app
        .hits
        .status
        .iter()
        .find_map(|(rect, item)| (*item == StatusItem::Agent).then_some(*rect))
        .unwrap();
    let background_sample = (entry_rect.x + 3.0, entry_rect.y + 4.0);
    app.on_mouse_move(0.0, 0.0);
    paint(&mut app);
    assert!(near(pixel(&app, background_sample), app.palette.frame_bg));

    app.on_mouse_move(entry.0, entry.1);
    paint(&mut app);
    let agent_hover = pixel(&app, background_sample);
    assert!(!near(agent_hover, app.palette.frame_bg));
    let outside = (entry_rect.x + 1.0, entry_rect.y + 1.0);
    assert!(!near(pixel(&app, outside), app.palette.hover));

    let settings = app
        .hits
        .status_buttons
        .iter()
        .find_map(|(rect, action)| (*action == winc_keymap::Action::Settings).then_some(*rect))
        .unwrap();
    app.on_mouse_move(settings.x + settings.w / 2.0, settings.y + settings.h / 2.0);
    paint(&mut app);
    let settings_sample = (settings.x + 3.0, settings.y + 4.0);
    assert_eq!(pixel(&app, settings_sample), agent_hover);

    app.agent.as_mut().unwrap().connection = Connection::Ready;
    paint(&mut app);
    let new = app
        .agent
        .as_ref()
        .unwrap()
        .hits
        .iter()
        .find_map(|(rect, hit)| matches!(hit, Hit::New).then_some(*rect))
        .unwrap();
    app.on_mouse_move(new.x + new.w * 0.5, new.y + new.h * 0.5);
    paint(&mut app);
    let outside = (new.x + 1.0, new.y + 1.0);
    assert!(!near(pixel(&app, outside), app.palette.hover));

    let panel = app.agent_rects().body;
    assert!(near(
        pixel(&app, (panel.x + 1.0, panel.y + 1.0)),
        app.palette.frame_bg
    ));
}

#[test]
fn agent_attaches_the_editor_selection_and_opens_local_references() {
    let root = sample_folder("agent-context");
    let mut app = app_with(&root, false);
    let root = app.editor.workspace.as_ref().unwrap().root.clone();
    app.open_path(&root.join("short.rs"));
    app.go_to(1, 4, 7);
    app.agent_attach(true);
    let panel = app.agent.as_ref().unwrap();
    assert_eq!(panel.attachments[0].path(), "short.rs");

    let follow = |app: &mut App, file: &str| {
        let link = crate::app::agent::Link::parse(&format!("{file}:2:5"), true).unwrap();
        app.finish_agent_link(root.clone(), Some(root.join(file)), link, false);
        let doc = app.editor.active().unwrap();
        assert_eq!(doc.name(), file);
        assert_eq!(doc.text().pos_to_line_col(doc.selection.head), (1, 4));
    };
    let tab_count = app.editor.tab_count();
    for file in ["a.txt", "Cargo.toml", "Dockerfile"] {
        follow(&mut app, file);
        assert_eq!(app.preview_index(), app.editor.active);
        assert_eq!(app.editor.tab_count(), tab_count + 1);
    }

    paint(&mut app);
    let preview = app.preview_index().unwrap();
    let tab = app
        .hits
        .tabs
        .iter()
        .find(|h| h.index == preview)
        .unwrap()
        .tab;
    let at = (tab.x + tab.w / 2.0, tab.y + tab.h / 2.0);
    right_click(&mut app, at);
    assert!(menu_commands(&app).contains(&(MenuCommand::KeepTab, true)));
    app.run_menu_command(MenuCommand::KeepTab);
    assert_eq!(app.preview_index(), None);
    right_click(&mut app, at);
    assert!(
        !menu_commands(&app)
            .iter()
            .any(|&(cmd, _)| cmd == MenuCommand::KeepTab)
    );

    follow(&mut app, "a.txt");
    assert_eq!(app.editor.tab_count(), tab_count + 2);
    let preview = app.preview_index().unwrap();
    follow(&mut app, "Dockerfile");
    assert_eq!(app.preview_index(), Some(preview));
    assert_eq!(app.editor.tab_count(), tab_count + 2);

    let mut config = app.config.clone();
    config.preview_on_click = Some(false);
    app.adopt_config(config);
    assert_eq!(app.tabs.preview, None);
    follow(&mut app, "Cargo.toml");
    assert_eq!(app.preview_index(), None);
    assert_eq!(app.editor.tab_count(), tab_count + 3);
}

#[test]
fn standalone_agent_shows_a_composer_without_file_actions() {
    let mut app = blank_app(true);
    app.window.controls = true;
    paint(&mut app);
    let button = codex_button(&app).unwrap();
    click(&mut app, button);
    if std::env::var_os("WINC_SNAPSHOT_DIR").is_some() {
        shoot(&mut app, "codex-standalone-dark");
    } else {
        paint(&mut app);
    }
    let panel = app.agent.as_ref().unwrap();
    assert!(panel.field.view.area.h > 0.0);
    assert_eq!(panel.rects.body.y, app.layout.top_bar.y);
    assert!(near(
        pixel(
            &app,
            (
                panel.rects.body.x + 2.0,
                panel.rects.body.y + TOP_BAR_END + 2.0,
            ),
        ),
        app.palette.editor_bg
    ));
    assert!(
        !panel
            .hits
            .iter()
            .any(|(_, hit)| matches!(hit, crate::app::agent::Hit::StartReview(_)))
    );
    let (close, _) = panel
        .hits
        .iter()
        .find(|(_, hit)| matches!(hit, crate::app::agent::Hit::Close))
        .unwrap();
    assert_eq!((close.w, close.h), (BUTTON, BUTTON));
    assert_eq!(close.y, app.layout.sidebar_button.y);
    assert!(close.right() <= app.layout.controls.x);
    assert!(app.caption_controls().contains(close));
    let point = (close.x + close.w / 2.0, close.y + close.h / 2.0);
    assert!(!app.over_title_bar(point.0, point.1));
    assert!(app.over_title_bar(panel.rects.body.x + SIDEBAR_GAP + BUTTON_SMALL, point.1));
    let controls = app.layout.controls;
    assert!(!app.agent_click(controls.x + 4.0, controls.y + 4.0));
    click(&mut app, point);
    assert!(!app.agent.as_ref().unwrap().shown);
}

#[test]
fn agent_header_puts_workspaces_above_session_actions() {
    use crate::app::agent::{Connection, Hit, Tab};

    let mut app = blank_app(false);
    app.window.controls = true;
    app.toggle_agent();
    app.agent.as_mut().unwrap().connection = Connection::Ready;

    for width in [750.0, 240.0] {
        app.agent.as_mut().unwrap().width = width;
        paint(&mut app);
        let panel = app.agent.as_ref().unwrap();
        let caption_controls = app.caption_controls();
        let session_actions: Vec<_> = panel
            .hits
            .iter()
            .filter(|(_, hit)| matches!(hit, Hit::New | Hit::Show(Tab::History)))
            .collect();
        assert!(matches!(
            session_actions.as_slice(),
            [(_, Hit::New), (_, Hit::Show(Tab::History))]
        ));
        for (rect, _) in &session_actions {
            assert!(rect.y > app.layout.sidebar_button.y);
            assert!(rect.right() <= panel.rects.body.right());
            assert!(!caption_controls.contains(rect));
        }

        let panel_controls: Vec<_> = panel
            .hits
            .iter()
            .filter(|(_, hit)| matches!(hit, Hit::Maximize | Hit::Close))
            .collect();
        assert!(matches!(
            panel_controls.as_slice(),
            [(_, Hit::Maximize), (_, Hit::Close)]
        ));
        for (rect, _) in &panel_controls {
            assert_eq!(rect.y, app.layout.sidebar_button.y);
            assert!(rect.right() <= app.layout.controls.x);
            assert!(caption_controls.contains(rect));
        }
        assert!(
            session_actions[1].0.x - session_actions[0].0.right() > 0.0,
            "the new and history buttons should retain a visible gap"
        );
        assert!(session_actions[0].0.y > panel_controls[0].0.bottom());
    }
}

#[test]
fn agent_header_panel_controls_show_state_aware_tooltips() {
    use crate::app::agent::Hit;

    let mut app = blank_app(false);
    app.window.controls = true;
    app.toggle_agent();
    app.pointer.cursor_inside = true;
    paint(&mut app);

    let control = |app: &App, wanted: &dyn Fn(&Hit) -> bool| {
        app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .find_map(|(rect, hit)| wanted(hit).then_some(*rect))
            .unwrap()
    };
    let hover = |app: &mut App, rect: Rect| {
        app.on_mouse_move(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
        crate::view::tooltip::tooltip_for_test(app).unwrap()
    };

    let maximize = control(&app, &|hit| matches!(hit, Hit::Maximize));
    assert_eq!(
        hover(&mut app, maximize),
        (maximize, winc_i18n::t!("agent-maximize-panel").to_owned())
    );

    app.agent.as_mut().unwrap().maximized = true;
    app.relayout();
    paint(&mut app);
    let restore = control(&app, &|hit| matches!(hit, Hit::Maximize));
    assert_eq!(
        hover(&mut app, restore),
        (restore, winc_i18n::t!("agent-restore-panel").to_owned())
    );

    let close = control(&app, &|hit| matches!(hit, Hit::Close));
    assert_eq!(
        hover(&mut app, close),
        (close, winc_i18n::t!("agent-close-sidebar").to_owned())
    );
}

#[test]
fn agent_chinese_spacing_and_digit_stay_stable_during_ime_input() {
    let mut app = blank_app(false);
    app.toggle_agent();
    app.edit_field(|field| field.insert("那这个问答 在工作区切换以后5"));
    app.blink.visible = false;
    paint(&mut app);

    let field_view = &app.agent.as_ref().unwrap().field.view;
    let area = field_view.area;
    let stops = field_view.stops.clone();
    let crop_prefix = |app: &App| {
        let frame = app.frame.renderer.as_ref().unwrap().snapshot().unwrap();
        let x0 = (area.x * SCALE) as usize;
        let x1 = ((area.x + stops.last().unwrap().1 - 2.0) * SCALE) as usize;
        let y0 = (area.y * SCALE).ceil() as usize;
        let y1 = (area.bottom() * SCALE).floor() as usize;
        (y0..y1)
            .flat_map(|y| {
                let row = y * frame.width as usize;
                frame.pixels[row + x0..row + x1].iter().copied()
            })
            .collect::<Vec<_>>()
    };
    let before = crop_prefix(&app);
    for preedit in ["ta", "tade", ""] {
        app.on_ime(Ime::Preedit(
            preedit.into(),
            Some((preedit.len(), preedit.len())),
        ));
        paint(&mut app);
        let field_view = &app.agent.as_ref().unwrap().field.view;
        assert_eq!(field_view.stops, stops);
        assert!(
            crop_prefix(&app) == before,
            "committed text moved during {preedit:?}"
        );
    }

    // Latin text committed next to the digit used to change the surrounding shaping run.
    app.on_ime(Ime::Preedit("hang".into(), Some((4, 4))));
    app.on_ime(Ime::Commit("hang".into()));
    paint(&mut app);
    let field_view = &app.agent.as_ref().unwrap().field.view;
    assert_eq!(&field_view.stops[..stops.len()], &stops);
    assert!(
        crop_prefix(&app) == before,
        "the digit changed after IME commit"
    );
}

#[test]
fn status_lock_can_pause_agent_review_and_dirty_files_save_on_focus_loss() {
    use crate::app::input::context_menu::MenuCommand;
    use std::time::Instant;
    use winc_config::AutoSave;

    let dir = sample_folder("agent-review-unlock");
    let path = dir.join("a.txt");
    let mut app = app_with(&path, false);
    app.config.auto_save = Some(AutoSave::OnFocusChange);
    let now = Instant::now();
    app.run(Command::Insert("x".into()));
    app.auto_save_tick(now);
    app.toggle_agent();
    assert!(app.agent_guard_active());
    assert_eq!(app.auto_save_tick(now), None);
    assert!(std::fs::read_to_string(&path).unwrap().starts_with('x'));

    paint(&mut app);
    app.open_status_menu(StatusItem::ReadOnly);
    assert!(menu_commands(&app).contains(&(MenuCommand::ReadOnlyAll(false), true)));
    app.run_menu_command(MenuCommand::ReadOnlyAll(false));
    app.relayout();
    assert!(!app.agent_guard_active());
    assert!(app.agent.as_ref().unwrap().shown);
    assert!(app.editor.active().unwrap().readonly_reason().is_none());

    app.focus = Focus::Editor;
    app.run(Command::Insert("y".into()));
    app.auto_save_tick(now);
    app.focus = Focus::Search;
    app.auto_save_tick(now);
    assert!(!std::fs::read_to_string(&path).unwrap().starts_with("xy"));
    app.focus = Focus::Agent;
    assert_eq!(app.auto_save_tick(now), None);
    assert!(std::fs::read_to_string(&path).unwrap().starts_with("xy"));

    paint(&mut app);
    app.open_status_menu(StatusItem::ReadOnly);
    app.run_menu_command(MenuCommand::ReadOnlyAll(true));
    assert!(app.agent_guard_active());
    assert!(app.editor.active().unwrap().readonly_reason().is_some());

    app.open_status_menu(StatusItem::ReadOnly);
    app.run_menu_command(MenuCommand::ReadOnlyAll(false));
    app.toggle_agent();
    assert!(!app.editor.all_locked());
    app.toggle_agent();
    assert!(app.agent_guard_active());
    let _ = std::fs::remove_dir_all(&dir);
}

fn pixel(app: &App, (x, y): (f32, f32)) -> u32 {
    let image = app.frame.renderer.as_ref().unwrap().snapshot().unwrap();
    let (x, y) = ((x * SCALE) as usize, (y * SCALE) as usize);
    image.pixels[y * image.width as usize + x]
}

fn near(px: u32, c: Color) -> bool {
    let ch = |shift: u32, v: f32| ((px >> shift) & 0xff).abs_diff((v * 255.0).round() as u32);
    ch(16, c.r) <= 2 && ch(8, c.g) <= 2 && ch(0, c.b) <= 2
}
