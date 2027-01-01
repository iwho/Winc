//! 输入的测试：浮层的焦点和快捷键、右键菜单、输入法接管的按键。

use super::*;

pub(super) mod menus;

#[test]
fn losing_focus_cancels_a_pressed_confirmation_button() {
    let mut app = blank_app(false);
    app.show_confirm("删除文件", "", "删除", |_| None);
    paint(&mut app);
    let button = app.overlays.alert.as_ref().unwrap().parts.buttons[0];
    let point = (button.x + 4.0, button.y + 4.0);
    app.on_mouse_move(point.0, point.1);
    app.on_mouse_down(MouseButton::Left);
    app.focus_changed(false);
    app.focus_changed(true);
    app.on_mouse_up(MouseButton::Left);
    assert!(app.overlays.alert.is_some());
    click(&mut app, point);
    assert!(app.overlays.alert.is_none());
}

#[test]
fn status_bar_and_popup_items_activate_on_release() {
    let mut app = blank_app(false);
    app.new_file();
    paint(&mut app);

    let rect = app
        .hits
        .status
        .iter()
        .find_map(|&(r, item)| (item == StatusItem::Language).then_some(r))
        .expect("language status item should be painted");
    let point = (rect.x + 4.0, rect.y + 4.0);

    // 按下后拖开松手不应弹出菜单。
    app.on_mouse_move(point.0, point.1);
    app.on_mouse_down(MouseButton::Left);
    assert!(app.popup().is_none());
    app.on_mouse_move(point.0, rect.y - 40.0);
    app.on_mouse_up(MouseButton::Left);
    assert!(app.popup().is_none());

    // 在同一项上按下并松开才弹出菜单。
    app.on_mouse_move(point.0, point.1);
    app.on_mouse_down(MouseButton::Left);
    assert!(app.popup().is_none());
    app.on_mouse_up(MouseButton::Left);
    assert!(app.popup().is_some());
    paint(&mut app);

    // 菜单项按下不立即执行，移开松开取消；在同一项上松开才执行并关闭菜单。
    let row_rect = app.popup().unwrap().levels[0]
        .row_rects
        .iter()
        .zip(&app.popup().unwrap().levels[0].rows)
        .find_map(|(&r, row)| matches!(row, PopupRow::Item { enabled: true, .. }).then_some(r))
        .expect("enabled language item");
    let item_pt = (row_rect.x + 8.0, row_rect.y + 4.0);
    app.on_mouse_move(item_pt.0, item_pt.1);
    app.on_mouse_down(MouseButton::Left);
    assert!(app.popup().is_some());
    app.on_mouse_move(0.0, 0.0);
    app.on_mouse_up(MouseButton::Left);
    assert!(app.popup().is_some());

    app.on_mouse_move(item_pt.0, item_pt.1);
    app.on_mouse_down(MouseButton::Left);
    assert!(app.popup().is_some());
    app.on_mouse_up(MouseButton::Left);
    assert!(app.popup().is_none());
}

#[test]
fn status_bar_popovers_close_on_reclick_blank_area_and_other_status_items() {
    use crate::app::BarButtonId;
    use winc_editor::git::{Head, Status};
    use winc_keymap::Action;

    let mut app = blank_app(false);
    app.config.remote_enabled = Some(true);
    app.new_file();
    app.git.status = Some(Status {
        head: Some(Head::Branch("main".into())),
        ..Status::default()
    });
    paint(&mut app);

    let bar = app.layout.status;
    let status_rect = |app: &App, item: StatusItem| {
        app.hits
            .status
            .iter()
            .find_map(|&(r, i)| (i == item).then_some(r))
            .unwrap_or_else(|| panic!("status item {item:?} should be painted"))
    };
    let center = |r: cpui_render::Rect| (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let left_end = app
        .hits
        .crumbs
        .iter()
        .map(|(r, _)| r.right())
        .chain(
            app.hits
                .status
                .iter()
                .filter(|(_, i)| *i == StatusItem::Remote)
                .map(|(r, _)| r.right()),
        )
        .fold(bar.x, f32::max);
    let right_start = app
        .hits
        .status
        .iter()
        .filter(|(_, i)| *i != StatusItem::Remote)
        .map(|(r, _)| r.x)
        .chain(app.hits.status_buttons.iter().map(|(r, _)| r.x))
        .fold(bar.right(), f32::min);
    let blank = ((left_end + right_start) / 2.0, bar.y + bar.h / 2.0);
    assert!(
        right_start - left_end > 20.0,
        "expected blank area in status bar"
    );
    app.on_mouse_move(blank.0, blank.1);
    assert_eq!(app.pointer.hover, Hover::None);

    let pos_pt = center(status_rect(&app, StatusItem::Position));
    let enc_pt = center(status_rect(&app, StatusItem::Encoding));
    let branch_pt = center(status_rect(&app, StatusItem::Branch));
    let notices_pt = center(
        app.bar_button_rect(BarButtonId::Builtin(Action::RecentNotices))
            .expect("notices button should be painted"),
    );
    let remote_pt = center(
        app.bar_button_rect(BarButtonId::Builtin(Action::RemoteConnect))
            .expect("remote button should be painted"),
    );

    // 转到行（顶部中央输入条）：再次点击、点击状态栏空白处、点击其他状态栏项都能关闭。
    click(&mut app, pos_pt);
    assert!(app.bars.goto_input.is_some());
    paint(&mut app);
    click(&mut app, pos_pt);
    assert!(app.bars.goto_input.is_none());
    assert_eq!(app.focus, Focus::Editor);

    paint(&mut app);
    click(&mut app, pos_pt);
    assert!(app.bars.goto_input.is_some());
    paint(&mut app);
    click(&mut app, blank);
    assert!(app.bars.goto_input.is_none());
    assert_eq!(app.focus, Focus::Editor);

    paint(&mut app);
    click(&mut app, pos_pt);
    assert!(app.bars.goto_input.is_some());
    paint(&mut app);
    click(&mut app, enc_pt);
    assert!(app.bars.goto_input.is_none());
    assert!(app.popup().is_some());
    paint(&mut app);
    click(&mut app, blank);
    assert!(app.popup().is_none());

    // 通知、SSH、Git 分支浮窗：再次点击与点击状态栏空白处均直接收起。
    for (pt, is_open) in [
        (
            notices_pt,
            (|a: &App| a.overlays.picker.open && a.overlays.picker.notices()) as fn(&App) -> bool,
        ),
        (
            remote_pt,
            (|a: &App| a.overlays.picker.open && a.overlays.picker.remote().is_some())
                as fn(&App) -> bool,
        ),
        (
            branch_pt,
            (|a: &App| a.overlays.picker.open && a.overlays.picker.branch_rows().is_some())
                as fn(&App) -> bool,
        ),
    ] {
        paint(&mut app);
        click(&mut app, pt);
        assert!(is_open(&app));
        paint(&mut app);
        click(&mut app, pt);
        assert!(!app.overlays.picker.open);

        paint(&mut app);
        click(&mut app, pt);
        assert!(is_open(&app));
        paint(&mut app);
        click(&mut app, blank);
        assert!(!app.overlays.picker.open);
    }
}

#[test]
fn problems_button_collapses_drawer_when_only_deferred_session_terminals_exist() {
    use crate::app::BarButtonId;
    use winc_keymap::Action;

    let mut app = blank_app(false);
    app.config.lsp_enabled = Some(true);
    app.config.lsp_problems = Some(true);
    app.config.terminal_enabled = Some(true);
    // 模拟重开工作区时保存的终端会话尚在 `want` 中等待，辅助进程尚未启动。
    app.terminal.want = vec![b"/remote/work".to_vec()];
    paint(&mut app);

    let button = app
        .bar_button_rect(BarButtonId::Builtin(Action::ToggleProblems))
        .expect("problems button should be painted");
    let pt = (button.x + button.w / 2.0, button.y + button.h / 2.0);

    // 首次点击展开底部抽屉并显示「问题」标签。
    click(&mut app, pt);
    app.terminal.primary.motion = None;
    paint(&mut app);
    assert!(app.problems_tab_shown());
    assert!(app.terminal.primary.open);
    assert!(app.layout.terminal.h > 0.0);

    // 再次点击应关闭「问题」标签并收起空抽屉，同时保留延后恢复的终端会话。
    click(&mut app, pt);
    app.terminal.primary.motion = None;
    paint(&mut app);
    assert!(!app.problems_tab_open());
    assert!(!app.terminal.primary.open);
    assert_eq!(app.layout.terminal.h, 0.0);
    assert_eq!(app.terminal.want, vec![b"/remote/work".to_vec()]);

    // 对照：存在真实已打开终端标签时，再次点击仅关闭「问题」并保留底部抽屉显示终端。
    app.terminal.tabs.push(crate::app::terminal::TermTab::new(
        1,
        winc_pty::protocol::Size::default(),
    ));
    paint(&mut app);
    click(&mut app, pt);
    app.terminal.primary.motion = None;
    paint(&mut app);
    assert!(app.problems_tab_shown());
    click(&mut app, pt);
    app.terminal.primary.motion = None;
    paint(&mut app);
    assert!(!app.problems_tab_open());
    assert!(app.terminal.primary.open);
}
