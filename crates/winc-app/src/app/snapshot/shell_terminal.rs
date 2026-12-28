//! Native host contract for the ADE sidebar, including a real ConPTY smoke test.
use super::*;
use crate::app::input::context_menu::MenuEntry;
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

fn retained_app() -> App {
    let mut app = app(PathBuf::from("G:/selected-worktree"));
    app.config.terminal_enabled = Some(true);
    app.terminal
        .tabs
        .push(crate::app::terminal::TermTab::new(7, app.terminal_size()));
    app.toggle_terminal();
    paint(&mut app);
    app
}

fn assert_retained(app: &App, position: Option<bool>) {
    assert_eq!(
        app.terminal
            .all_tabs()
            .map(|tab| tab.id)
            .collect::<Vec<_>>(),
        [7]
    );
    assert_eq!(app.terminal.tab().unwrap().id, 7);
    assert!(
        app.terminal
            .groups
            .iter()
            .all(|group| group.editor.is_none())
    );
    assert!(!app.editor.tabs().iter().any(|doc| doc.terminal));
    assert_eq!(
        app.terminal.group_dock(app.terminal.group_at),
        crate::app::terminal::Dock::Primary
    );
    assert!(app.layout.terminal.w > 0.0);
    assert!(!app.terminal.primary.maximized);
    assert_eq!(app.config.terminal_right, position);
    assert_eq!(
        app.store.config_rev, 0,
        "invalid actions must never save config"
    );
    assert!(app.terminal.want.is_empty());
}

#[test]
fn shell_terminal_fixed_layout_header_and_action_entries_preserve_session_and_config() {
    use crate::app::terminal::HeaderHit;
    use winc_keymap::Action;
    let mut app = retained_app();
    let position = app.config.terminal_right;
    for (_, hit) in &app.hits.terminal {
        assert!(!matches!(
            hit,
            HeaderHit::Editor | HeaderHit::Maximize | HeaderHit::Position
        ));
    }
    for action in [
        Action::MoveTerminalToEditor,
        Action::MoveTerminalToOtherDock,
        Action::MaximizeTerminal,
        Action::ToggleTerminalPosition,
        Action::NewEditorTerminal,
    ] {
        assert!(!app.action_available(action));
        assert!(!app.run_action(action));
        assert_retained(&app, position);
    }
    // Header dispatch and settings also call these methods without action_available.
    app.move_terminal_to_editor();
    app.toggle_terminal_maximized();
    app.toggle_terminal_position();
    app.set_terminal_position(!app.terminal_right());
    assert_retained(&app, position);
}

#[test]
fn shell_terminal_fixed_layout_context_menu_entries_cannot_move_or_write_config() {
    let mut app = retained_app();
    let position = app.config.terminal_right;
    let card = app.layout.terminal;
    for command in [
        MenuCommand::MoveTerminalToEditor,
        MenuCommand::MoveTerminalToDock(!app.terminal_group_right()),
        MenuCommand::TerminalMaximize,
        MenuCommand::TerminalDock,
    ] {
        right_click(&mut app, (card.x + card.w / 2.0, card.y + card.h / 2.0));
        let menu = app
            .overlays
            .context_menu
            .as_ref()
            .expect("native terminal menu");
        assert!(
            menu.entries.contains(&MenuEntry::Item(command, false)),
            "{command:?}"
        );
        // Dispatch even a stale/enabled menu selection through the real command entry.
        app.run_menu_command(command);
        assert_retained(&app, position);
    }
}

#[test]
fn shell_terminal_fixed_layout_drag_and_low_level_moves_keep_visible_session() {
    use crate::app::terminal::groups::GroupDrop;
    use crate::app::terminal::{Dock, HeaderHit};
    use crate::app::workspace::panes::TabDrop;
    let mut app = retained_app();
    let position = app.config.terminal_right;
    let tab = app
        .hits
        .terminal
        .iter()
        .find_map(|(rect, hit)| matches!(hit, HeaderHit::Tab(0)).then_some(*rect))
        .expect("native terminal tab");
    app.on_mouse_move(tab.x + tab.w / 2.0, tab.y + tab.h / 2.0);
    app.on_mouse_down(MouseButton::Left);
    app.on_mouse_move(300.0, 300.0);
    assert!(app.terminal_tab_dragged_out());
    assert!(app.terminal_editor_drop().is_none());
    app.on_mouse_up(MouseButton::Left);
    assert_retained(&app, position);
    app.move_terminal_tab_to_editor(
        7,
        TabDrop::Into {
            pane: app.editor.panes.focused,
            at: None,
        },
    );
    app.move_terminal_tab(7, GroupDrop::New(1, Dock::Other));
    assert_retained(&app, position);
    app.toggle_terminal();
    app.toggle_terminal();
    assert_retained(&app, position);
}

#[test]
fn shell_terminal_classic_layout_keeps_header_and_editor_move_available() {
    use crate::app::terminal::HeaderHit;
    use winc_keymap::Action;
    let mut app = blank_app(false);
    app.config.terminal_enabled = Some(true);
    app.terminal
        .tabs
        .push(crate::app::terminal::TermTab::new(7, app.terminal_size()));
    app.terminal.primary.open = true;
    app.relayout();
    paint(&mut app);
    for expected in [HeaderHit::Editor, HeaderHit::Maximize, HeaderHit::Position] {
        assert!(app.hits.terminal.iter().any(|(_, hit)| *hit == expected));
    }
    app.focus = Focus::Terminal;
    assert!(app.action_available(Action::MoveTerminalToEditor));
    assert!(app.run_action(Action::MoveTerminalToEditor));
    assert!(app.editor.active().unwrap().terminal);
    assert_eq!(app.terminal.tab().unwrap().id, 7);
    assert!(app.layout.editor.w > 0.0);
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
