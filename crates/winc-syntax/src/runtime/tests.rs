//! 运行时语言的编译、缓存、嵌入和替换。

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ropey::Rope;

use super::*;
use crate::Token;

fn await_ready(registry: &LanguageRegistry, id: &str, highlighter: &mut Highlighter, text: &Rope) {
    let until = Instant::now() + Duration::from_secs(4);
    loop {
        let ready = highlighter.prepare(text, 0);
        match registry.status(id) {
            LanguageStatus::Ready if ready => return,
            LanguageStatus::Error(error) => panic!("{error}"),
            _ => assert!(Instant::now() < until, "{id}"),
        }
        std::thread::yield_now();
    }
}

fn register(registry: &LanguageRegistry, source: &str) -> String {
    registry.register(Path::new("test.syntax"), source).unwrap()
}

fn read(highlighter: &mut Highlighter, text: &Rope, line: usize) -> Vec<Token> {
    let mut tokens = Vec::new();
    highlighter.tokens(text, line, &mut tokens);
    tokens
}

#[test]
fn runtime_replaces_removes_and_inherits_only_in_its_window() {
    let first = LanguageRegistry::new();
    let second = LanguageRegistry::new();
    register(&first, "language parent\nmode code\n  /name/ type");
    register(
        &first,
        "language child\nextends parent\nmode code\n  /new/ keyword",
    );
    register(&second, "language child\nmode code\n  /name/ number");
    let mut local = first.highlighter("child");
    let mut other = second.highlighter("child");
    let text = Rope::from_str("new name\n");
    await_ready(&first, "child", &mut local, &text);
    await_ready(&second, "child", &mut other, &text);
    assert_eq!(
        read(&mut local, &text, 0)
            .iter()
            .map(|token| token.kind)
            .collect::<Vec<_>>(),
        [TokenKind::Keyword, TokenKind::Type]
    );
    assert_eq!(read(&mut other, &text, 0)[0].kind, TokenKind::Number);
    register(&first, "language parent\nmode code\n  /name/ function");
    let mut stale = Vec::new();
    local.known_tokens(0, &mut stale);
    assert!(stale.is_empty());
    await_ready(&first, "child", &mut local, &text);
    assert_eq!(read(&mut local, &text, 0)[1].kind, TokenKind::Function);
    assert!(first.remove("child"));
    assert!(read(&mut local, &text, 0).is_empty());
    assert_eq!(read(&mut other, &text, 0)[0].kind, TokenKind::Number);
}

#[test]
fn embedded_grammar_survives_a_failed_override_and_a_reload() {
    let registry = LanguageRegistry::new();
    let mut highlighter = registry.highlighter("d");
    let text = Rope::from_str("return");
    register(&registry, "language d\nmode code\n  /x*/ text");
    assert!(registry.select_now("d").is_none());
    await_ready(builtin(), "d", &mut highlighter, &text);
    assert_eq!(read(&mut highlighter, &text, 0)[0].kind, TokenKind::Keyword);

    // 首次读取只启动新规则的编译，当前帧仍沿用内嵌的 D 规则。
    register(&registry, "language d\nmode code\n  /return/ number");
    assert_eq!(read(&mut highlighter, &text, 0)[0].kind, TokenKind::Keyword);
    await_ready(&registry, "d", &mut highlighter, &text);
    assert_eq!(read(&mut highlighter, &text, 0)[0].kind, TokenKind::Number);
    assert!(highlighter.has_runtime_grammar());
    registry.remove("d");
    assert_eq!(read(&mut highlighter, &text, 0)[0].kind, TokenKind::Keyword);
    assert!(!highlighter.has_runtime_grammar());
}

#[test]
fn invalid_definitions_return_a_location_and_reason() {
    let registry = LanguageRegistry::new();
    let path = Path::new("bad.syntax");
    let huge = "x".repeat(MAX_DEFINITION_BYTES + 1);
    assert!(
        registry
            .register(path, &huge)
            .unwrap_err()
            .starts_with("bad.syntax:1: definition exceeds")
    );
    for (source, location, reason) in [
        (
            "language invalid\nmode code\n  /x(?=y)/ text",
            "3",
            "look-around",
        ),
        ("language invalid\nmode code\n  /x*/ text", "3", "empty"),
        (
            "language invalid\nmode code\n  /x{99999999}/ text",
            "3",
            "limit",
        ),
        (
            "language invalid\nmode code base code\n  /x/ text",
            "2",
            "cycle",
        ),
    ] {
        let id = registry.register(path, source).unwrap();
        let (tx, rx) = mpsc::channel();
        registry.set_waker(move || {
            let _ = tx.send(());
        });
        assert!(!registry.highlighter(&id).prepare(&Rope::from_str("x"), 0));
        rx.recv_timeout(Duration::from_secs(4)).unwrap();
        let LanguageStatus::Error(error) = registry.status(&id) else {
            panic!("{source}")
        };
        assert!(
            error.starts_with(&format!("bad.syntax:{location}:")) && error.contains(reason),
            "{error}"
        );
    }
}
