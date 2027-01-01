//! 语言服务器的修饰符经过解码和主题规则匹配后仍能独立生效。

use super::*;

#[test]
fn simultaneous_modifiers_contribute_independent_style_properties() {
    let dir = tempfile::tempdir().unwrap();
    let file = std::path::Path::new("theme.json");
    winc_backend::fs::write(
        dir.path().join(file),
        br#"{"semanticTokenColors":{
            "variable.defaultLibrary":{"italic":true},
            "variable.readonly":{"bold":true},
            "method.declaration":{"bold":true}
        }}"#,
    )
    .unwrap();
    let (theme, warnings) = winc_theme::ThemeEntry::load_plugin(dir.path(), file, "test").unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let options = SemanticOptions {
        types: vec!["variable".into(), "method".into()],
        modifiers: vec![
            "readonly".into(),
            "defaultLibrary".into(),
            "definition".into(),
            "declaration".into(),
        ],
        full: true,
        delta: false,
        range: false,
    };
    let tokens = SemanticTokens::Full {
        id: None,
        // N 同时为只读与标准库变量，f 为标准库方法的定义。
        data: vec![0, 0, 1, 0, 0b0011, 0, 2, 1, 1, 0b0110],
    };
    let cache = decode(
        tokens,
        None,
        &options,
        &Rope::from_str("N f"),
        PositionEncoding::Utf16,
        0,
        false,
    )
    .unwrap();
    let style = |token: Token| theme.palette.token_style(token.kind, token.scope);
    assert_eq!(
        style(cache.tokens[0].token),
        winc_theme::TokenStyle {
            bold: true,
            italic: true
        }
    );
    assert!(style(cache.tokens[1].token).bold);
}
