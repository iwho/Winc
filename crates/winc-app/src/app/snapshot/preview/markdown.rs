//! Markdown 预览的测试：各类块的排版、目录、链接和滚动。

use super::*;

/// 回归（#426）：从别的编辑器复制几百行粘贴到 Markdown 文档里，只粘贴进前面几十行。剪贴板里的
/// HTML 片段被写入的程序截短（片段范围按字符计算，内容含中文时结尾提前），转换后的代码块代替了
/// 完整的纯文本。HTML 只是纯文本的开头一段时改用纯文本；完整的照常写成代码块。
#[test]
fn a_cut_short_html_copy_pastes_the_whole_text() {
    let (mut app, dir) = live_doc("md-paste-cut", "前文\n");
    put_caret(&mut app, "前文", true);
    let lines: Vec<String> = (1..=300)
        .map(|i| format!("let x{i} = \"第{i}行\";"))
        .collect();
    let text = lines.join("\n");
    let html = |count: usize| format!("<pre>{}</pre>", lines[..count].join("\n"));
    app.clipboard.copied = Some(text.clone());
    // 截短的片段没有结束标签。
    app.clipboard.copied_html = Some(html(40).trim_end_matches("</pre>").to_owned());
    app.paste();
    assert!(doc_text(&app).ends_with(&format!("{text}\n")));
    assert!(!doc_text(&app).contains("```"));

    app.run(winc_editor::Command::Insert("\n\n".into()));
    app.clipboard.copied_html = Some(html(300));
    app.paste();
    assert!(doc_text(&app).ends_with(&format!("```\n{text}\n```\n")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hovering_a_blockquote_shows_and_triggers_copy_button_without_breaking_nested_code() {
    let text = "\
> 引用第一行
> 引用第二行

> 外层说明
>
> ```rust
> let inside = 42;
> ```
";
    let (mut app, dir) = live_doc("md-quote-copy", text);
    assert_eq!(app.hits.markdown_codes.len(), 3);

    // 悬停纯引用块左上区域并点击复制按钮：复制完整引用正文，不含 `>` 前缀。
    let first_quote = app.hits.markdown_codes[0];
    app.on_mouse_move(first_quote.x + 12.0, first_quote.y + 12.0);
    paint(&mut app);
    let copy_rect = app
        .hits
        .markdown_links
        .iter()
        .find(|(_, url, ..)| url == crate::app::preview::markdown::laid::COPY)
        .expect("quote copy button hit")
        .0;
    click(&mut app, (copy_rect.x + 4.0, copy_rect.y + 4.0));
    assert_eq!(
        app.clipboard.copied.as_deref(),
        Some("引用第一行\n引用第二行")
    );

    // 悬停嵌套在引用块内部的代码块：代码块自身的复制优先，不被外层引用覆盖。
    let nested_code = app.hits.markdown_codes[1];
    app.on_mouse_move(nested_code.x + 12.0, nested_code.y + 12.0);
    paint(&mut app);
    let code_copy = app
        .hits
        .markdown_links
        .iter()
        .find(|(_, url, ..)| url == crate::app::preview::markdown::laid::COPY)
        .expect("nested code copy button hit")
        .0;
    click(&mut app, (code_copy.x + 4.0, code_copy.y + 4.0));
    assert_eq!(app.clipboard.copied.as_deref(), Some("let inside = 42;"));
    let _ = std::fs::remove_dir_all(&dir);
}
