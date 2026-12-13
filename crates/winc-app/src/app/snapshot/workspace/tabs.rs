//! 标签栏的测试：按序号与最近使用切换、拖动调整顺序、把未命名文档拖到文件树上另存、多选与关闭、
//! 双击关闭、窗口变窄时留住当前标签，以及图片和 SVG 的预览标签。

use super::*;

/// 返回第 `index` 个标签（从 0 起）内的一点：距标签左边缘 20 逻辑像素，垂直居中。
fn tab_point(app: &App, index: usize) -> (f32, f32) {
    let rect = app.hits.tabs.iter().find(|h| h.index == index).unwrap().tab;
    (rect.x + 20.0, rect.y + rect.h / 2.0)
}

/// 未命名文档的标签拖到文件树中的目录上松开：在该目录中插入填好名字的输入行，确认后文档保存为
/// 该目录中的新文件，仍是原来的标签。
#[test]
fn inactive_documents_are_unloaded_in_lru_order_without_closing_tabs() {
    let dir = sample_folder("tabs-loaded-lru");
    let paths = ["a.txt", "b.txt", "c.txt", "d.txt"].map(|name| dir.join(name));
    for (i, path) in paths.iter().enumerate() {
        std::fs::write(path, format!("line 0\nline {i}\n")).unwrap();
    }

    let mut app = blank_app(false);
    app.config.max_loaded_tabs = Some(2);
    let open = |app: &mut App, path: &Path| {
        let index = app.editor.open(path);
        app.editor.active = Some(index);
        app.relayout();
        index
    };

    let a = open(&mut app, &paths[0]);
    let doc = &mut app.editor.documents[a];
    let position = doc.text().line_col_to_pos(1, 2);
    doc.selection = Selection::point(position);
    let b = open(&mut app, &paths[1]);
    let _c = open(&mut app, &paths[2]);
    assert!(app.editor.documents[a].is_pending());
    assert!(!app.editor.documents[b].is_pending());
    assert!(!app.editor.active().unwrap().is_pending());

    // 再访问 b 后打开 d：c 比 b 更久未用，应被卸载；a 本来就已卸载。
    app.editor.active = Some(b);
    app.relayout();
    let _d = open(&mut app, &paths[3]);
    assert!(app.editor.documents[a].is_pending());
    assert!(app.editor.documents[2].is_pending());
    assert!(!app.editor.documents[b].is_pending());
    assert!(!app.editor.documents[3].is_pending());

    // 标签数量不变；切回旧标签时从磁盘重新读取，并接回卸载前的位置。
    assert_eq!(app.editor.tab_count(), 4);
    app.editor.active = Some(a);
    assert!(app.editor.load(a));
    let doc = &app.editor.documents[a];
    assert_eq!(doc.text().pos_to_line_col(doc.selection.head), (1, 2));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unsaved_documents_are_never_unloaded_for_the_memory_limit() {
    use winc_core::{Change, EditKind, Transaction};

    let dir = sample_folder("tabs-loaded-dirty");
    let paths = ["a.txt", "b.txt", "c.txt"].map(|name| dir.join(name));
    for path in &paths {
        std::fs::write(path, "text\n").unwrap();
    }

    let mut app = blank_app(false);
    app.config.max_loaded_tabs = Some(1);
    let a = app.editor.open(&paths[0]);
    app.editor.active = Some(a);
    let doc = &mut app.editor.documents[a];
    let before = Selection::point(0);
    let after = Selection::point(1);
    doc.apply(Transaction::new(
        vec![Change {
            start: 0,
            removed: String::new(),
            inserted: "x".to_owned(),
        }],
        before,
        after,
        EditKind::Other,
    ));
    assert!(doc.is_dirty());

    let _b = app.editor.open(&paths[1]);
    app.editor.active = Some(1);
    app.relayout();
    let _c = app.editor.open(&paths[2]);
    app.editor.active = Some(2);
    app.relayout();

    assert!(!app.editor.documents[a].is_pending());
    assert!(app.editor.documents[1].is_pending());
    assert!(!app.editor.documents[2].is_pending());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dropping_an_untitled_tab_on_a_folder_saves_it_there() {
    let dir = search_folder("tabs-save-drop");
    let mut app = app_with(&dir, false);
    app.new_file();
    app.run(winc_editor::Command::Insert("draft".into()));
    let id = app.editor.active().unwrap().id;
    paint(&mut app);
    let (x, y) = tab_point(&app, 0);
    app.on_mouse_move(x, y);
    app.on_mouse_down(MouseButton::Left);
    let (x, y) = tree_row_center(&app, 0);
    app.on_mouse_move(x, y);
    app.on_mouse_up(MouseButton::Left);
    let src = dir.join("src");
    let input = app.panels.name_input.as_ref().unwrap();
    assert_eq!((&input.dir, input.field.text()), (&src, "untitled.txt"));

    app.submit_name_input();
    let path = src.join("untitled.txt");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "draft");
    let doc = app.editor.document(id).unwrap();
    assert_eq!(doc.path.as_deref(), Some(path.as_path()));
    assert!(!doc.is_dirty());
    assert_eq!(app.editor.tab_count(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 开启「关闭标签页时放弃修改」后关闭标签不询问、不写盘，退出仍然询问。
#[test]
fn closing_a_tab_discards_edits_only_when_enabled() {
    let dir = sample_folder("close-discard");
    let file = dir.join("a.txt");
    std::fs::write(&file, "a\n").unwrap();
    let mut app = app_with(&file, false);
    app.config.close_without_saving = Some(true);
    app.config.hot_exit = Some(false);
    app.run(winc_editor::Command::Insert("x".into()));
    app.close_tab(app.editor.active.unwrap());
    assert!(app.closing.prompt.is_none() && app.editor.documents.is_empty());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "a\n");

    app.open_path(&file);
    app.run(winc_editor::Command::Insert("x".into()));
    app.request_close(crate::app::lifecycle::closing::CloseRequest::Quit);
    assert!(app.closing.prompt.is_some() && !app.closing.quit_requested);
    let _ = std::fs::remove_dir_all(&dir);
}
