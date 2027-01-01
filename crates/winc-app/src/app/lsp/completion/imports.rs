//! Python 导入语句中名称的补全时机。

use std::borrow::Cow;

use winc_core::Lines;

use super::*;

/// 在 `from … import`、左括号或逗号后输入空格时，询问未声明空格触发的服务器。
pub(super) fn naming_imports(app: &mut App, cursor: Cursor, typed: &str) -> bool {
    const LINE_MAX: usize = 1024;
    if typed != " " {
        return false;
    }
    let Some(doc) = app.editor.document_mut(cursor.doc) else {
        return false;
    };
    if doc.highlighter.language().id != "python" {
        return false;
    }
    let head = cursor.head;
    let (line, col) = doc.text().pos_to_line_col(head);
    if col > LINE_MAX {
        return false;
    }
    let Some(prefix) = doc
        .text()
        .rope()
        .and_then(|rope| rope.get_slice(head - col..head))
    else {
        return false;
    };
    let prefix: Cow<'_, str> = prefix.into();
    let mut words = prefix.split_whitespace();
    let (Some("from"), Some(_), Some(import)) = (words.next(), words.next(), words.next()) else {
        return false;
    };
    if prefix.contains(['#', ';']) || import != "import" && !import.starts_with("import(") {
        return false;
    }
    let prefix = prefix.trim_end();
    if !(prefix.ends_with([',', '(']) || import == "import" && words.next().is_none()) {
        return false;
    }
    // 行首的 from 也可能是跨行字符串里的示例。
    doc.prepare_highlight(line);
    doc.highlighter.known_quoted(line) == Some(false)
}
