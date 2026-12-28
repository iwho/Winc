//! Native host contract for the ADE sidebar, including a real ConPTY smoke test.
use super::*;
use crate::shell::{FrameMeta, HostContext, ShellHost, ShellTerminalRequest, ShellToolsView};

struct TerminalShell {
    terminal: bool,
    open: bool,
    cwd: PathBuf,
}

impl ShellHost for TerminalShell {
    fn frame_meta(&self, _: (f32, f32)) -> FrameMeta {
        FrameMeta {
            tools_rect: self.open.then(|| Rect::new(600.0, 8.0, 360.0, 600.0)),
            tools_terminal_content: self.open && self.terminal,
            tools_bot_context: true,
            ..Default::default()
        }
    }
    fn on_terminal_toggled(&mut self, ctx: &mut HostContext<'_>) {
        if self.open && self.terminal {
            self.open = false;
            self.terminal = false;
        } else {
            self.open = true;
            self.terminal = true;
            ctx.actions.open_terminal = Some(ShellTerminalRequest {
                cwd: Some(self.cwd.clone()),
            });
        }
    }
    fn on_tools_tab_clicked(&mut self, _: &mut HostContext<'_>, _: ShellToolsView) {
        self.terminal = false;
    }
    fn on_bot_tab_clicked(&mut self, _: &mut HostContext<'_>) {
        self.terminal = false;
    }
    fn on_tools_collapsed(&mut self, _: &mut HostContext<'_>) {
        self.open = false;
    }
}

fn app(cwd: PathBuf) -> App {
    let mut app = blank_app(false);
    app.shell = Some(Box::new(TerminalShell {
        terminal: false,
        open: false,
        cwd,
    }));
    app
}

#[test]
fn shell_terminal_native_geometry_drawing_tabs_and_hidden_focus() {
    let mut app = app(PathBuf::from("G:/selected-worktree"));
    // Retain an existing native session: opening must not create a replacement.
    app.terminal
        .tabs
        .push(crate::app::terminal::TermTab::new(7, app.terminal_size()));
    app.toggle_terminal();
    assert_eq!(app.focus, Focus::Terminal);
    assert_eq!(
        app.layout.terminal,
        Rect::new(600.0, 8.0 + TOP_BAR, 360.0, 600.0 - TOP_BAR)
    );
    assert!(app.shell_native_tools_at(610.0, 200.0));
    assert_eq!(app.layout.tree, Rect::default());
    paint(&mut app);
    assert!(
        !app.hits.terminal.is_empty(),
        "native terminal header was drawn"
    );
    let original = app.terminal.tab().unwrap().id;
    let files = app.sidebar_tabs()[0].0;
    click(&mut app, (files.x + 1.0, files.y + 1.0));
    assert_eq!(app.focus, Focus::Tree);
    assert_eq!(app.layout.terminal, Rect::default());
    assert!(app.hits.terminal.is_empty());
    app.toggle_terminal();
    assert_eq!(app.terminal.tab().unwrap().id, original);
    let bot = app.shell_bot_tab_rect().unwrap();
    click(&mut app, (bot.x + 1.0, bot.y + 1.0));
    assert_eq!(app.focus, Focus::Agent);
    app.toggle_terminal();
    app.set_terminal_open(false); // native header / shortcut collapse
    assert!(app.shell_meta.tools_rect.is_none());
    assert_eq!(app.focus, Focus::Agent);
    assert_eq!(app.terminal.tab().unwrap().id, original);
    app.toggle_terminal();
    app.toggle_terminal(); // status/shortcut toggle hides, preserving the dock
    assert_eq!(app.layout.terminal, Rect::default());
    assert_eq!(app.focus, Focus::Agent);
    assert_eq!(app.terminal.tabs.len(), 1);
}

#[cfg(windows)]
#[test]
#[ignore = "requires WINC_PTY pointing at a built native helper"]
fn shell_terminal_real_helper_cwd_and_process_survive_hidden_sidebar() {
    use std::time::{Duration, Instant};
    let dir = sample_folder("shell-terminal-native");
    let marker = dir.join("terminal-survived.txt");
    let mut app = app(dir.clone());
    app.config.terminal_shell = Some("cmd.exe".into());
    app.config.terminal_shell_integration = Some(false);
    app.toggle_terminal();
    fn wait(app: &mut App, ready: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !ready(app) {
            assert!(
                Instant::now() < deadline,
                "terminal timeout: {:?}",
                app.terminal.error
            );
            app.poll_terminal();
            app.sync_terminal();
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    wait(&mut app, |app| app.terminal.tab().is_some());
    let id = app.terminal.tab().unwrap().id;
    // A shell variable distinguishes this live process from a replacement shell.
    // A relative output file verifies the cwd passed through the native spawn path.
    app.on_ime(winit::event::Ime::Commit(
        "set ADE_RETAINED=retained-process\r".into(),
    ));
    app.on_ime(winit::event::Ime::Commit(
        "ping -n 3 127.0.0.1 >nul & echo %ADE_RETAINED%>terminal-survived.txt\r".into(),
    ));
    let files = app.sidebar_tabs()[0].0;
    click(&mut app, (files.x + 1.0, files.y + 1.0));
    assert_eq!(app.focus, Focus::Tree);
    assert_eq!(app.layout.terminal, Rect::default());
    app.toggle_terminal();
    assert_eq!(app.terminal.tab().unwrap().id, id);
    app.toggle_terminal();
    assert_eq!(app.focus, Focus::Agent);
    assert!(app.terminal_ready());
    // Input after hiding must not reach the shell, while its running command completes.
    app.on_ime(winit::event::Ime::Commit(
        "echo hidden-input>terminal-survived.txt\r".into(),
    ));
    wait(&mut app, |_| {
        std::fs::read_to_string(&marker).is_ok_and(|s| s.trim() == "retained-process")
    });
    app.toggle_terminal();
    assert_eq!(app.focus, Focus::Terminal);
    assert_eq!(app.terminal.tab().unwrap().id, id);
    assert_eq!(app.terminal.tabs.len(), 1);
    paint(&mut app);
    assert!(!app.hits.terminal.is_empty());
    app.on_ime(winit::event::Ime::Commit("exit\r".into()));
    wait(&mut app, |app| app.terminal.tabs.is_empty());
    drop(app);
    std::fs::remove_dir_all(dir).unwrap();
}
