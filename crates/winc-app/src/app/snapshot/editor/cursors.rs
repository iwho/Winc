//! 多光标与列选择的测试：键位表中的快捷键、`⌥` 单击、`⇧⌥` 拖动与中键拖动、多光标的复制粘贴。

use super::*;

/// 测试样本：6 行长短不一的 Rust 代码，用于区分列位置与行尾。
const CODE: &str = "fn main() {\n    let alpha = 1;\n    let beta = 2;\n    let gamma = 3;\n    println!(\"{alpha} {beta} {gamma}\");\n}\n";

/// 打开内容为 [`CODE`] 的 `src/main.rs` 并绘制一帧，返回界面与目录。
fn cursors_app(name: &str, dark: bool) -> (App, PathBuf) {
    let dir = sample_folder(name);
    std::fs::write(dir.join("src/main.rs"), CODE).unwrap();
    let mut app = app_with(&dir.join("src/main.rs"), dark);
    app.focus = Focus::Editor;
    paint(&mut app);
    (app, dir)
}

fn text(app: &App) -> String {
    let doc = app.editor.active().unwrap();
    doc.text_range(0, usize::MAX).unwrap()
}

#[test]
fn copy_and_paste_with_several_cursors() {
    let (mut app, dir) = cursors_app("cursor-clipboard", false);
    let doc = app.editor.active_mut().unwrap();
    let start = |line| doc.text().line_start(line);
    let all = vec![
        Selection::new(start(1) + 8, start(1) + 13),
        Selection::new(start(2) + 8, start(2) + 12),
        Selection::new(start(3) + 8, start(3) + 13),
    ];
    doc.set_selections(all, 2);

    // 复制：各选区的文字以换行符连接。粘贴到三个光标处时，每个光标各得一行。
    app.copy(false);
    assert_eq!(app.clipboard.copied.as_deref(), Some("alpha\nbeta\ngamma"));
    app.run(Command::LineEnd { extend: false });
    app.paste();
    assert!(
        text(&app).contains("let alpha = 1;alpha\n    let beta = 2;beta\n    let gamma = 3;gamma")
    );
    app.run(Command::Undo);

    // 剪切只删除选中的文字；光标处没有选区时复制整行。
    app.run(Command::LineStart { extend: true });
    app.copy(true);
    assert_eq!(
        app.clipboard.copied.as_deref(),
        Some("let alpha = 1;\nlet beta = 2;\nlet gamma = 3;")
    );
    assert!(text(&app).contains("{\n    \n    \n    \n    println!"));
    app.run(Command::Undo);
    app.run(Command::LineEnd { extend: false });
    app.copy(false);
    assert_eq!(
        app.clipboard.copied.as_deref(),
        Some("    let alpha = 1;\n    let beta = 2;\n    let gamma = 3;\n")
    );
    // 整行粘贴：剪贴板的行数与光标数相同，每个光标所在行的上方各插入一行。
    app.paste();
    assert!(
        text(&app).contains(
            "    let alpha = 1;\n    let alpha = 1;\n    let beta = 2;\n    let beta = 2;"
        )
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_only_editor_caret_stays_visible_and_blinks_again_after_unlock() {
    use std::time::Instant;

    let dir = sample_folder("blink-read-only");
    let mut app = app_with(&dir.join("short.rs"), false);
    app.focus = Focus::Editor;
    app.window.focused = true;
    let id = app.editor.active().unwrap().id;

    app.set_read_only(id, true);
    for elapsed in [crate::app::BLINK, crate::app::BLINK * 3] {
        app.blink.epoch = Instant::now() - elapsed;
        app.blink.visible = false;
        assert_eq!(app.tick(), None);
        assert!(app.blink.visible);
    }

    app.set_read_only(id, false);
    assert!(app.blink.visible);
    assert_eq!(app.tick(), Some(app.blink.epoch + crate::app::BLINK));
    app.blink.epoch = Instant::now() - crate::app::BLINK;
    assert_eq!(app.tick(), Some(app.blink.epoch + crate::app::BLINK * 2));
    assert!(!app.blink.visible);

    app.set_read_only_all(true);
    app.blink.epoch = Instant::now() - crate::app::BLINK;
    assert_eq!(app.tick(), None);
    assert!(app.blink.visible);
    app.focus_changed(false);
    assert_eq!(app.tick(), None);
    assert!(!app.blink.visible);

    let _ = std::fs::remove_dir_all(&dir);
}
