//! 定义预取测试：复用已就绪结果与预读文件、保留已点击的查询、取消清理。

use std::sync::Arc;

use winc_config::Config;
use winc_editor::Editor;
use winc_lsp::{Location, Position, PositionEncoding, Range};

use super::*;

fn test_server(root: PathBuf) -> ServerKey {
    ServerKey {
        root,
        program: "server".into(),
        args: Vec::new(),
        options: None,
        user_options: None,
        env: Vec::new(),
        overrides: Vec::new(),
        plugin_env: false,
        python: None,
        project: None,
    }
}

#[test]
fn prefetched_definition_and_file_open_immediately_on_click() {
    let dir = tempfile::tempdir().unwrap();
    let src_local = dir.path().join("caller.rs");
    let dst_local = dir.path().join("callee.rs");
    std::fs::write(&src_local, "fn caller() { target(); }\n").unwrap();
    std::fs::write(&dst_local, "// header\nfn target() {}\n").unwrap();

    let target = winc_backend::Target::new("prefetch-host").unwrap();
    let root = winc_backend::virtual_path(&target, b"/work");
    let source = winc_backend::virtual_path(&target, b"/work/caller.rs");
    let dest = winc_backend::virtual_path(&target, b"/work/callee.rs");

    let mut app = App::for_test(Editor::default(), Config::default());
    let src_idx = app.editor.open_pending(&source);
    let src_id = app.editor.documents[src_idx].id;
    let src_opened = Document::read_with_progress(&src_local, &ReadProgress::default());
    app.editor.finish_load(
        app.editor
            .begin_load(src_idx)
            .unwrap()
            .with_opened(src_opened),
    );
    app.editor.active = Some(src_idx);
    app.editor.active_mut().unwrap().selection = winc_core::Selection::point(15);
    let revision = app.editor.active().unwrap().revision;

    let key = PrefetchKey {
        doc: src_id,
        revision,
        from: 14,
        to: 20,
        quoted_at: None,
    };
    let uri = winc_editor::shell::lsp_uri(&dest).unwrap();
    let range = Range {
        start: Position {
            line: 1,
            character: 3,
        },
        end: Position {
            line: 1,
            character: 9,
        },
    };
    let opened = Document::read_with_progress(&dst_local, &ReadProgress::default());
    let file = PrefetchedFile::from_ready(dest.clone(), opened);
    app.lsp.prefetch.state = PrefetchState::Ready {
        key,
        server: Box::new(test_server(root)),
        wake: 0,
        encoding: PositionEncoding::Utf16,
        locations: vec![Location {
            uri,
            range,
            selection: range,
            origin: None,
        }],
        file: Some(file),
    };

    assert!(app.try_prefetched_definition(false));
    let doc = app.editor.active().unwrap();
    assert_eq!(doc.path.as_deref(), Some(dest.as_path()));
    assert!(!doc.is_pending());
    assert!(app.disk.loads.prefetched.is_none());
    assert_eq!(
        doc.text_range(doc.selection.from(), doc.selection.to())
            .as_deref(),
        Some("target")
    );
}

/// 点击字符串中的名字后立即松开修饰键，仍接收这次跳转的应答；移到别处后不再接收。
#[test]
fn releasing_the_modifier_keeps_a_clicked_definition() {
    let mut app = App::for_test(Editor::default(), Config::default());
    app.new_file();
    app.run(winc_editor::Command::Insert(r#""total-tax""#.into()));
    let doc = app.editor.active_mut().unwrap();
    doc.selection = winc_core::Selection::point(8);
    let key = PrefetchKey {
        doc: doc.id,
        revision: doc.revision,
        from: 7,
        to: 10,
        quoted_at: Some(8),
    };
    app.lsp.prefetch.target = Some(key);
    app.lsp.prefetch.state = PrefetchState::Querying { key, promote: None };
    assert!(app.try_prefetched_definition(false));
    app.update_definition_prefetch(None);
    assert!(app.lsp.prefetch.accepts_reply(key));

    app.editor.active_mut().unwrap().selection = winc_core::Selection::point(1);
    app.update_definition_prefetch(None);
    assert!(!app.lsp.prefetch.accepts_reply(key));
}

#[test]
fn clearing_prefetch_cancels_inflight_read_and_drops_stale_reply() {
    let dir = tempfile::tempdir().unwrap();
    let file_path = dir.path().join("a.rs");
    std::fs::write(&file_path, "fn a() {}\n").unwrap();

    let mut app = App::for_test(Editor::default(), Config::default());
    app.open_path(&file_path);
    let doc_id = app.editor.active().unwrap().id;
    let target = winc_backend::Target::new("prefetch-cancel").unwrap();
    let dest = winc_backend::virtual_path(&target, b"/work/dest.rs");
    let progress = ReadProgress::default();
    let slot = Arc::default();
    let file = PrefetchedFile {
        path: dest,
        progress: Some(progress.clone()),
        slot,
    };
    let key = PrefetchKey {
        doc: doc_id,
        revision: 1,
        from: 0,
        to: 4,
        quoted_at: None,
    };
    app.lsp.prefetch.state = PrefetchState::Ready {
        key,
        server: Box::new(test_server("/work".into())),
        wake: 0,
        encoding: PositionEncoding::Utf16,
        locations: Vec::new(),
        file: Some(file),
    };

    assert!(!progress.is_cancelled());
    app.lsp.prefetch.clear();
    assert!(progress.is_cancelled());
    assert!(!app.lsp.prefetch.accepts_reply(key));
}
