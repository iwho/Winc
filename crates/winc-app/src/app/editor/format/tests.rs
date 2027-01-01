//! 格式化的测试：后台结果的收取与保存前的步骤。

use super::*;

impl App {
    /// 等待后台格式化完成并处理结果，最长等待 20 秒；没有正在进行的格式化时立即返回。
    ///
    /// 测试中没有事件循环。
    pub(in crate::app) fn wait_formatting(&mut self) {
        let end = Instant::now() + Duration::from_secs(20);
        while !self.format.running.is_empty() && Instant::now() < end {
            let id = if let Some((id, token)) = self
                .format
                .running
                .iter()
                .find_map(|r| r.lsp.as_ref().map(|c| (r.id, c.token)))
            {
                self.lsp_hub().borrow_mut().drain(None);
                self.receive_lsp();
                self.poll_formatting();
                self.format_progress_tick(Instant::now());
                if self.lsp_task_index(token).is_some() {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                id
            } else {
                let Ok((id, result)) = self
                    .format
                    .receiver
                    .recv_timeout(end.saturating_duration_since(Instant::now()))
                else {
                    return;
                };
                self.formatting_done(id, result);
                id
            };
            if !self
                .format
                .running
                .iter()
                .any(|r| r.id == id && r.sections.is_some())
            {
                break;
            }
        }
    }

    /// 返回正在后台格式化的文件数。
    pub(in crate::app) fn formatting_count(&self) -> usize {
        self.format.running.len()
    }
}

#[test]
fn plain_text_and_cross_language_selection_use_configured_commands() {
    use winc_config::Config;
    use winc_editor::Editor;

    let wait_planned_and_done = |app: &mut App| {
        let end = Instant::now() + Duration::from_secs(20);
        while (!app.format.planning.is_empty() || !app.format.running.is_empty())
            && Instant::now() < end
        {
            app.poll_formatting();
            if !app.format.running.is_empty() {
                app.wait_formatting();
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    };

    let mut config = Config::default();
    config
        .format_commands
        .insert("text".into(), "tr a-z A-Z".into());
    config
        .format_commands
        .insert("json".into(), "tr a-z A-Z".into());
    let mut app = App::for_test(Editor::default(), config);

    // 未保存纯文本缓冲在显式配置 `format.commands.text` 后可正常格式化。
    app.new_file();
    app.run(winc_editor::Command::Insert("hello world\n".into()));
    app.format_active();
    wait_planned_and_done(&mut app);
    assert_eq!(
        app.editor
            .active()
            .unwrap()
            .text()
            .rope()
            .unwrap()
            .to_string(),
        "HELLO WORLD\n"
    );

    // 在纯文本文件中仅选中部分片段并按 JSON 格式化，不改变文件语言和周边文本。
    let end = app.editor.active().unwrap().text().end_pos();
    app.editor.active_mut().unwrap().selection = winc_core::Selection::new(0, end);
    app.run(winc_editor::Command::Insert(
        "log: {\"k\":\"v\"} end\n".into(),
    ));
    let doc = app.editor.active_mut().unwrap();
    let full = doc.text().rope().unwrap().to_string();
    let start = full.find("{\"k\":\"v\"}").unwrap();
    let end = start + "{\"k\":\"v\"}".len();
    doc.selection = winc_core::Selection::new(start, end);
    let json = winc_syntax::detect("a.json");
    app.format_selection_as(json);
    wait_planned_and_done(&mut app);
    let doc = app.editor.active().unwrap();
    assert_eq!(doc.highlighter.language().id, "text");
    assert_eq!(
        doc.text().rope().unwrap().to_string(),
        "log: {\"K\":\"V\"} end\n"
    );
}
