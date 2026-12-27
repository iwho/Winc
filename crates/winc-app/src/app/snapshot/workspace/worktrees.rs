//! “工作区”切换的测试：列表位置、折叠、窗口内切换，以及各工作树独立的编辑和 Agent 现场。

use winc_core::Selection;
use winc_editor::git::{Head, Worktree};

use super::*;
use crate::app::agent::{Hit, Opening, Panel, WorktreeAgentState};

fn worktree(path: &Path, branch: &str) -> Worktree {
    Worktree {
        path: path.to_path_buf(),
        head: Some(Head::Branch(branch.to_owned())),
        oid: Some("0123456789abcdef".to_owned()),
        locked: false,
        origin: None,
        prunable: false,
    }
}

/// 测试目录没有真实的 `.git`，切换后补回发现结果，模拟 Git 刷新完成后的列表。
fn restore_git(app: &mut App, main: &Path, linked: &Path) {
    app.git.root = Some(main.to_path_buf());
    app.git.worktrees = vec![
        worktree(main, "main"),
        worktree(linked, "feature/workspaces"),
    ];
}

fn worktree_app(name: &str) -> (App, PathBuf, PathBuf) {
    let root = sample_folder(name);
    let main = root.join("main");
    let linked = root.join("feature");
    std::fs::create_dir_all(&main).unwrap();
    std::fs::create_dir_all(&linked).unwrap();
    let file = main.join("main.rs");
    let lines: String = (0..80).map(|line| format!("line {line}\n")).collect();
    std::fs::write(&file, lines).unwrap();
    let mut app = app_with(&file, false);
    app.config.git_enabled = Some(true);
    app.git.root = Some(main.clone());
    app.git.worktrees = vec![
        worktree(&main, "main"),
        worktree(&linked, "feature/workspaces"),
    ];
    paint(&mut app);
    (app, main, linked)
}

/// 工作区以横向轻标签常驻 Agent 顶部，左侧文件树区域不再重复列表。
///
/// 标签只列出已经打开的工作区：仓库里存在但没打开过的工作树不占标签。
#[test]
fn worktrees_are_horizontal_agent_tabs_and_remove_the_sidebar_section() {
    let (mut app, main, linked) = worktree_app("worktree-section");
    app.toggle_agent();
    paint(&mut app);
    // 仓库里有两个工作树，但窗口只打开了当前目录，标签只有一个。
    assert_eq!(app.worktree_items().len(), 2);
    let items = app.workspace_tabs();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].path, main);
    assert!(items[0].main && items[0].current);

    app.editor
        .workspace
        .as_mut()
        .unwrap()
        .set_alias(Some("项目工作区"));
    assert_eq!(app.workspace_tabs()[0].label, "项目工作区");

    // 切到另一个工作树后，两个打开的现场各占一个标签。
    app.switch_worktree(&linked);
    restore_git(&mut app, &main, &linked);
    paint(&mut app);
    let items = app.workspace_tabs();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].path, main);
    assert_eq!(items[1].path, linked);
    assert_eq!(items[0].label, "项目工作区");
    assert_eq!(items[1].label, winc_editor::display_name(&linked));
    assert_eq!(items[1].head.as_deref(), Some("feature/workspaces"));
    assert!(items[0].main && !items[0].current);
    assert!(!items[1].main && items[1].current);
    assert_eq!(items[0].agent_state, WorktreeAgentState::Idle);
    assert_eq!(items[1].agent_state, WorktreeAgentState::Idle);
    assert_eq!(app.layout.tree.bottom(), app.layout.outline.y);

    let panel = app.agent.as_ref().unwrap();
    let tabs: Vec<_> = panel
        .hits
        .iter()
        .filter_map(|(rect, hit)| {
            matches!(hit, Hit::WorkspaceTab(_)).then_some((*rect, hit.clone()))
        })
        .collect();
    assert_eq!(tabs.len(), 2);
    assert!(tabs.windows(2).all(|pair| pair[0].0.right() < pair[1].0.x));
    let main_tab = tabs
        .iter()
        .find(|(_, hit)| matches!(hit, Hit::WorkspaceTab(path) if path == &main))
        .unwrap()
        .0;
    click(&mut app, center(main_tab));
    assert_eq!(app.editor.root(), Some(main.as_path()));
    let _ = std::fs::remove_dir_all(root_of(&main));
}

/// 点击一个工作树会在同一窗口换入它的文件、光标和滚动位置；切回来后恢复原现场。
/// Parking a running worktree keeps its live state visible in the top tabs.
#[test]
fn worktree_tabs_show_parked_agent_running_state() {
    let (mut app, main, linked) = worktree_app("worktree-agent-status");
    app.toggle_agent();
    app.agent.as_mut().unwrap().opening = Some(Opening {
        request: 1,
        send: false,
        is_new: true,
    });
    app.switch_worktree(&linked);

    app.git.root = Some(main.clone());
    app.git.worktrees = vec![
        worktree(&main, "main"),
        worktree(&linked, "feature/workspaces"),
    ];
    let items = app.worktree_items();
    assert_eq!(items[0].agent_state, WorktreeAgentState::Running);
    assert_eq!(items[1].agent_state, WorktreeAgentState::Idle);
    paint(&mut app);
    assert_eq!(app.workspace_tabs().len(), 2);
    assert!(
        app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .filter(|(_, hit)| matches!(hit, Hit::WorkspaceTab(_)))
            .count()
            >= 2
    );
    let _ = std::fs::remove_dir_all(root_of(&main));
}

#[test]
fn switching_worktrees_restores_each_editors_live_context() {
    let (mut app, main, linked) = worktree_app("worktree-switch");
    let linked_file = linked.join("feature.rs");
    let lines: String = (0..80).map(|line| format!("feature {line}\n")).collect();
    std::fs::write(&linked_file, lines).unwrap();
    let main_file = main.join("main.rs");

    let index = app.editor.active.unwrap();
    app.editor.documents[index].selection = Selection::point(7);
    app.editor.documents[index].scroll_line = 1.0;

    app.switch_worktree(&linked);
    assert_eq!(app.editor.root(), Some(linked.as_path()));
    app.open_path(&linked_file);
    let index = app.editor.active.unwrap();
    app.editor.documents[index].selection = Selection::point(12);
    app.editor.documents[index].scroll_line = 2.0;

    // 测试目录没有真实的 `.git`；补回发现结果，模拟 Git 刷新完成后的列表。
    app.git.root = Some(main.clone());
    app.git.worktrees = vec![
        worktree(&main, "main"),
        worktree(&linked, "feature/workspaces"),
    ];
    app.switch_worktree(&main);
    assert_eq!(app.editor.root(), Some(main.as_path()));
    let doc = app.editor.active().unwrap();
    assert_eq!(doc.path.as_deref(), Some(main_file.as_path()));
    assert_eq!(doc.selection, Selection::point(7));
    assert_eq!(doc.scroll_line, 1.0);

    app.git.root = Some(main.clone());
    app.git.worktrees = vec![
        worktree(&main, "main"),
        worktree(&linked, "feature/workspaces"),
    ];
    app.switch_worktree(&linked);
    let doc = app.editor.active().unwrap();
    assert_eq!(doc.path.as_deref(), Some(linked_file.as_path()));
    assert_eq!(doc.selection, Selection::point(12));
    assert_eq!(doc.scroll_line, 2.0);
}

/// 即使关闭了自动保存，显式切换工作区前也会同步保存能安全写入的文件。
#[test]
fn switching_worktrees_saves_named_files_first() {
    let (mut app, main, linked) = worktree_app("worktree-save");
    app.config.auto_save = Some(winc_config::AutoSave::Off);
    app.run(Command::Insert("saved before switch\n".into()));
    assert!(app.editor.active().unwrap().is_dirty());

    app.switch_worktree(&linked);
    let text = std::fs::read_to_string(main.join("main.rs")).unwrap();
    assert!(text.starts_with("saved before switch\n"));
}

/// Agent 草稿随工作树停放；换回时恢复，新工作树从空草稿开始。
#[test]
fn each_worktree_keeps_an_independent_agent_draft() {
    let (mut app, main, linked) = worktree_app("worktree-agent");
    let mut panel = Box::new(Panel::new());
    panel.shown = false;
    panel.field.set_text("main-only draft");
    panel.root = Some(main.clone());
    panel.workspace_root = Some(main.clone());
    panel.git_repo = Some(main.clone());
    app.agent = Some(panel);

    app.switch_worktree(&linked);
    assert_eq!(
        app.agent.as_deref().unwrap().field.text(),
        "",
        "新工作树不应继承另一个工作树的 Agent 草稿"
    );

    app.git.root = Some(main.clone());
    app.git.worktrees = vec![
        worktree(&main, "main"),
        worktree(&linked, "feature/workspaces"),
    ];
    app.switch_worktree(&main);
    assert_eq!(
        app.agent.as_deref().unwrap().field.text(),
        "main-only draft"
    );
}

/// 关闭当前工作区标签：换到另一个开着的；只剩最后一个时收起 Agent 侧栏，目录继续开着。
#[test]
fn closing_workspaces_switches_away_and_hides_the_agent_at_the_last_one() {
    let (mut app, main, linked) = worktree_app("worktree-close");
    app.toggle_agent();
    app.switch_worktree(&linked);
    restore_git(&mut app, &main, &linked);
    paint(&mut app);
    assert_eq!(app.workspace_tabs().len(), 2);

    // 关掉当前工作区：换回另一个，被关掉的现场不再保留。
    app.close_workspace(&linked);
    restore_git(&mut app, &main, &linked);
    paint(&mut app);
    assert_eq!(app.editor.root(), Some(main.as_path()));
    assert_eq!(app.workspace_tabs().len(), 1);
    assert!(
        !app.worktree_contexts
            .keys()
            .any(|root| winc_editor::same_folder(root, &linked))
    );
    assert!(
        !app.worktree_agents
            .keys()
            .any(|root| winc_editor::same_folder(root, &linked))
    );

    // 只剩这一个时关闭标签：Agent 侧栏收起，打开的目录不变。
    app.close_workspace(&main);
    assert_eq!(app.editor.root(), Some(main.as_path()));
    assert!(!app.agent.as_ref().unwrap().shown);
    let _ = std::fs::remove_dir_all(root_of(&main));
}

#[test]
fn workspace_tab_menu_renames_an_inactive_tab_and_can_reset_its_name() {
    use crate::app::input::context_menu::MenuCommand;

    let (mut app, main, linked) = worktree_app("worktree-rename-menu");
    app.toggle_agent();
    app.switch_worktree(&linked);
    restore_git(&mut app, &main, &linked);
    paint(&mut app);
    let main_tab = app
        .agent
        .as_ref()
        .unwrap()
        .hits
        .iter()
        .find_map(|(rect, hit)| {
            matches!(hit, Hit::WorkspaceTab(path) if path == &main).then_some(*rect)
        })
        .unwrap();
    right_click(&mut app, center(main_tab));
    assert!(menu_commands(&app).contains(&(MenuCommand::RenameWorkspace, true)));
    app.run_menu_command(MenuCommand::RenameWorkspace);
    let form = app.overlays.form_dialog.as_mut().unwrap();
    assert_eq!(form.name.text(), winc_editor::display_name(&main));
    form.name.set_text("  主工作区  ");
    app.submit_form_dialog();

    assert_eq!(app.editor.root(), Some(linked.as_path()));
    assert_eq!(app.workspace_tabs()[0].label, "主工作区");
    assert_eq!(app.workspace_tabs()[0].head.as_deref(), Some("main"));
    app.state = winc_config::State::parse(&app.state.to_json());
    assert_eq!(app.workspace_tabs()[0].label, "主工作区");

    paint(&mut app);
    let main_tab = app
        .agent
        .as_ref()
        .unwrap()
        .hits
        .iter()
        .find_map(|(rect, hit)| {
            matches!(hit, Hit::WorkspaceTab(path) if path == &main).then_some(*rect)
        })
        .unwrap();
    right_click(&mut app, center(main_tab));
    app.run_menu_command(MenuCommand::RenameWorkspace);
    let form = app.overlays.form_dialog.as_mut().unwrap();
    assert_eq!(form.name.text(), "主工作区");
    form.name.set_text(" ");
    app.submit_form_dialog();
    assert_eq!(
        app.workspace_tabs()[0].label,
        winc_editor::display_name(&main)
    );
    assert!(!app.state.workspace_tab_names.contains_key(&main));

    let _ = std::fs::remove_dir_all(root_of(&main));
}

/// 右键标签弹出的菜单可以关闭除它以外的其他工作区。
#[test]
fn workspace_tab_menu_closes_other_workspaces() {
    use crate::app::input::context_menu::MenuCommand;

    let (mut app, main, linked) = worktree_app("worktree-menu");
    app.toggle_agent();
    app.switch_worktree(&linked);
    restore_git(&mut app, &main, &linked);
    paint(&mut app);
    let main_tab = app
        .agent
        .as_ref()
        .unwrap()
        .hits
        .iter()
        .find_map(|(rect, hit)| {
            matches!(hit, Hit::WorkspaceTab(path) if path == &main).then_some(*rect)
        })
        .expect("main workspace tab");
    assert_eq!(
        app.workspace_tab_at(center(main_tab).0, center(main_tab).1),
        Some(main.clone())
    );

    right_click(&mut app, center(main_tab));
    let commands = menu_commands(&app);
    assert!(commands.contains(&(MenuCommand::CloseWorkspace, true)));
    assert!(commands.contains(&(MenuCommand::CloseOtherWorkspaces, true)));

    app.run_menu_command(MenuCommand::CloseOtherWorkspaces);
    restore_git(&mut app, &main, &linked);
    paint(&mut app);
    assert_eq!(app.editor.root(), Some(main.as_path()));
    assert_eq!(app.workspace_tabs().len(), 1);
    assert!(
        !app.worktree_agents
            .keys()
            .any(|root| winc_editor::same_folder(root, &linked))
    );
    let _ = std::fs::remove_dir_all(root_of(&main));
}

/// 标签右端的「×」关闭这个工作区；最后一个时收起 Agent 侧栏。
#[test]
fn workspace_tab_close_button_hides_the_agent_for_the_last_workspace() {
    use crate::app::input::context_menu::MenuCommand;

    let (mut app, main, _linked) = worktree_app("worktree-close-button");
    app.toggle_agent();
    paint(&mut app);
    // 只有一个工作区时「关闭其他工作区」不可用。
    let tab = app
        .agent
        .as_ref()
        .unwrap()
        .hits
        .iter()
        .find_map(|(rect, hit)| matches!(hit, Hit::WorkspaceTab(_)).then_some(*rect))
        .expect("current workspace tab");
    right_click(&mut app, center(tab));
    let commands = menu_commands(&app);
    assert!(commands.contains(&(MenuCommand::CloseWorkspace, true)));
    assert!(commands.contains(&(MenuCommand::CloseOtherWorkspaces, false)));
    app.overlays.context_menu = None;
    paint(&mut app);
    let close = app
        .agent
        .as_ref()
        .unwrap()
        .hits
        .iter()
        .find_map(|(rect, hit)| matches!(hit, Hit::CloseWorkspace(_)).then_some(*rect))
        .expect("close button for the current workspace");

    click(&mut app, center(close));
    assert_eq!(app.editor.root(), Some(main.as_path()));
    assert!(!app.agent.as_ref().unwrap().shown);
    let _ = std::fs::remove_dir_all(root_of(&main));
}

/// 截图：Agent 顶部横向工作区标签与第二行会话操作。
#[test]
#[ignore = "截图，手动运行"]
fn shoot_worktrees() {
    let (mut app, main, linked) = worktree_app("worktree-shot");
    app.toggle_agent();
    app.switch_worktree(&linked);
    restore_git(&mut app, &main, &linked);
    paint(&mut app);
    shoot(&mut app, "workspace-worktrees");
}

fn center(rect: Rect) -> (f32, f32) {
    (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0)
}

fn root_of(path: &Path) -> PathBuf {
    path.parent().unwrap().to_path_buf()
}

#[test]
fn agent_side_chat_follows_workspace_tabs_and_preserves_independent_drafts() {
    let (mut app, main, linked) = worktree_app("worktree-agent-side-chat");
    app.toggle_agent();
    app.switch_worktree(&linked);
    restore_git(&mut app, &main, &linked);
    app.switch_worktree(&main);
    restore_git(&mut app, &main, &linked);
    app.agent.as_mut().unwrap().maximized = true;
    paint(&mut app);

    let hit = |app: &App, wanted: &dyn Fn(&Hit) -> bool| {
        app.agent
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .find_map(|(rect, hit)| wanted(hit).then_some(*rect))
            .unwrap()
    };
    let click = |app: &mut App, rect: Rect| {
        let (x, y) = center(rect);
        assert!(app.agent_click(x, y));
        paint(app);
    };
    let maximize = hit(&app, &|hit| matches!(hit, Hit::Maximize));
    let split = hit(&app, &|hit| matches!(hit, Hit::Split));
    assert_eq!(maximize.y, split.y);
    assert!(maximize.right() < split.x);
    click(&mut app, split);
    assert!(!app.agent.as_ref().unwrap().plan_only);
    assert!(app.agent_split.peer.as_ref().unwrap().plan_only);
    let (left, divider, right) = app.agent_split_rects().unwrap();
    assert_eq!(divider.y, app.layout.top_bar.bottom());
    assert_eq!(divider.x, left.right());
    assert_eq!(divider.right(), right.x);
    assert!(divider.w > 0.0);

    app.agent.as_mut().unwrap().field.set_text("main draft");
    let right_input = app.agent_split.peer.as_ref().unwrap().field.view.area;
    assert!(right_input.x >= right.x);
    click(&mut app, right_input);
    assert!(app.agent_split.focus_right);
    app.edit_field(|field| field.insert("side draft"));

    let linked_tab = hit(
        &app,
        &|hit| matches!(hit, Hit::WorkspaceTab(path) if path == &linked),
    );
    click(&mut app, linked_tab);
    restore_git(&mut app, &main, &linked);
    paint(&mut app);
    let primary = app.agent.as_ref().unwrap();
    let secondary = app.agent_split.peer.as_ref().unwrap();
    assert_eq!(primary.root.as_deref(), Some(linked.as_path()));
    assert_eq!(secondary.root.as_deref(), Some(linked.as_path()));
    assert!(primary.field.text().is_empty());
    assert!(secondary.field.text().is_empty());

    let main_tab = hit(
        &app,
        &|hit| matches!(hit, Hit::WorkspaceTab(path) if path == &main),
    );
    click(&mut app, main_tab);
    assert_eq!(app.agent.as_ref().unwrap().field.text(), "main draft");
    assert_eq!(
        app.agent_split.peer.as_ref().unwrap().field.text(),
        "side draft"
    );

    let split = hit(&app, &|hit| matches!(hit, Hit::Split));
    click(&mut app, split);
    assert!(app.agent_split_rects().is_none());
    assert_eq!(app.agent.as_ref().unwrap().field.text(), "main draft");
}

#[test]
fn experiment_close_offers_return_discard_and_close_without_switching() {
    use crate::app::MenuCommand;
    let (mut app, main, linked) = worktree_app("experiment-actions");
    app.toggle_agent();
    app.switch_worktree(&linked);
    restore_git(&mut app, &main, &linked);
    app.git.root = Some(linked.clone());
    app.git.worktrees[1].origin = Some(winc_editor::git::WorktreeOrigin {
        branch: "main".into(),
        oid: "a".repeat(40),
        experiment: "feature/workspaces".into(),
        path: main.clone(),
    });
    paint(&mut app);
    let close = app
        .agent
        .as_ref()
        .unwrap()
        .hits
        .iter()
        .find_map(|(rect, hit)| {
            matches!(hit,Hit::CloseWorkspace(path) if path==&linked).then_some(*rect)
        })
        .unwrap();
    click(&mut app, center(close));
    let actions = menu_commands(&app);
    assert!(actions.contains(&(MenuCommand::ReturnWorkspace(1), true)));
    assert!(actions.contains(&(MenuCommand::DiscardWorkspace, true)));
    assert!(actions.contains(&(MenuCommand::CloseWorkspace, true)));
    assert_eq!(app.editor.root(), Some(linked.as_path()));
    assert!(app.experiment_index(&main).is_none());
    let _ = std::fs::remove_dir_all(root_of(&main));
}

#[test]
fn experiment_reviews_commits_then_cleans_only_the_approved_branch() {
    use std::process::Command;
    fn git_in(path: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(path)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    fn git_wait(app: &mut App, done: impl Fn(&App) -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
        while !done(app) {
            assert!(
                std::time::Instant::now() < deadline,
                "waiting for Git: {:?}",
                app.git.problem
            );
            app.poll_git();
            app.poll_commit();
            app.poll_branch_ops();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let root = sample_folder("experiment-roundtrip");
    git_in(&root, &["init", "-b", "main"]);
    git_in(&root, &["config", "user.name", "trial"]);
    git_in(&root, &["config", "user.email", "test@example.org"]);
    git_in(&root, &["config", "commit.gpgsign", "false"]);
    git_in(&root, &["add", "."]);
    git_in(&root, &["commit", "-m", "baseline"]);
    let child = root.with_extension("experiment");
    git_in(
        &root,
        &["worktree", "add", "-b", "trial", child.to_str().unwrap()],
    );
    std::fs::write(child.join("feature.txt"), "result").unwrap();
    git_in(&child, &["add", "feature.txt"]);
    // 先通过合回入口提交实验文件，再回到合回确认框。
    let mut app = app_with(&root, false);
    app.config.git_enabled = Some(true);
    app.git_folder_changed();
    app.trash = |path| std::fs::rename(path, path.with_extension("trashed"));
    app.git_refresh();
    git_wait(&mut app, |a| a.git.worktrees.len() == 2);
    let child = app.git.worktrees[1].path.clone();
    app.switch_worktree(&child);
    git_wait(&mut app, |a| {
        a.git.status.is_some() && a.git.worktrees.len() == 2
    });
    app.plan_experiment(child.clone(), Some(0), false);
    git_wait(&mut app, |a| a.git.branch.running.is_none());
    paint(&mut app);
    let select = app.overlays.alert.as_ref().unwrap().parts.buttons[0];
    click(&mut app, center(select));
    assert_eq!(app.editor.root(), Some(child.as_path()));
    app.git.commit.message.set_text("my feature");
    app.git_commit();
    git_wait(&mut app, |a| {
        a.overlays.alert.is_some() && a.git.branch.running.is_none()
    });
    assert!(
        app.overlays
            .alert
            .as_ref()
            .is_some_and(|alert| alert.checked)
    );
    paint(&mut app);
    let rect = app.overlays.alert.as_ref().unwrap().parts.buttons[0];
    click(&mut app, center(rect));
    git_wait(&mut app, |a| {
        a.git.branch.running.is_none()
            && a.git.status.as_ref().is_some_and(|s| s.operation.is_some())
    });
    assert_eq!(app.editor.root(), Some(root.as_path()));
    assert!(child.exists());
    assert_eq!(app.git.commit.message.text(), "my feature");
    app.git_commit();
    git_wait(&mut app, |a| {
        !a.git.commit.busy && a.git.branch.running.is_none() && !child.exists()
    });
    assert_eq!(
        std::fs::read_to_string(root.join("feature.txt")).unwrap(),
        "result"
    );
    assert!(child.with_extension("trashed").exists());
    let result = Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["branch", "--list", "trial"])
        .output()
        .unwrap();
    assert!(result.status.success() && result.stdout.is_empty());
    let _ = std::fs::remove_dir_all(child.with_extension("trashed"));

    // 确认丢弃未提交的实验时可以保留分支，取消不会动目录。
    let rejected = root.with_extension("rejected");
    git_in(
        &root,
        &[
            "worktree",
            "add",
            "-b",
            "rejected",
            rejected.to_str().unwrap(),
        ],
    );
    std::fs::write(rejected.join("discard.txt"), "unused").unwrap();
    app.git_refresh();
    git_wait(&mut app, |a| {
        a.git
            .worktrees
            .iter()
            .any(|w| w.branch() == Some("rejected"))
    });
    for button in [0, 1] {
        app.plan_experiment(rejected.clone(), None, true);
        git_wait(&mut app, |a| a.git.branch.running.is_none());
        paint(&mut app);
        let alert = app.overlays.alert.as_mut().unwrap();
        alert.checked = false;
        let rect = alert.parts.buttons[button];
        click(&mut app, center(rect));
        git_wait(&mut app, |a| a.git.branch.running.is_none());
        assert_eq!(rejected.exists(), button == 0);
    }
    git_in(&root, &["show-ref", "--verify", "refs/heads/rejected"]);
    assert!(!root.join("discard.txt").exists());
    let _ = std::fs::remove_dir_all(rejected.with_extension("trashed"));
    let _ = std::fs::remove_dir_all(root);
}
