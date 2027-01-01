//! Git 界面的跨平台测试，不依赖外部 Git 进程。

use super::*;
use winc_editor::git::{Change, Entry, Status};

#[test]
fn status_branch_picker_closes_on_second_click_and_outside_press() {
    let folder = sample_folder("git-status-picker-click");
    let mut app = app_with(&folder, false);
    app.git.root = Some(app.editor.root().unwrap().to_path_buf());
    app.git.status = Some(Status {
        head: Some(winc_editor::git::Head::Branch("main".into())),
        ..Status::default()
    });
    paint(&mut app);
    let branch = app
        .hits
        .status
        .iter()
        .find(|(_, item)| *item == StatusItem::Branch)
        .map(|(r, _)| (r.x + r.w / 2.0, r.y + r.h / 2.0))
        .unwrap();
    let editor = app.layout.editor;
    for point in [branch, (editor.x + 10.0, editor.y + 10.0)] {
        click(&mut app, branch);
        paint(&mut app);
        assert!(app.branch_picker_from(GitAnchor::Status));
        click(&mut app, point);
        paint(&mut app);
        assert!(!app.overlays.picker.open);
    }
    std::fs::remove_dir_all(&folder).unwrap();
}

/// 暂存区视图按暂存区和工作区分组；切换视图只改变分组，不改变仓库状态。
#[test]
fn staging_groups_partition_index_and_worktree_changes() {
    use crate::app::CommitGroup::{Changes, Conflicts, Staged, Untracked};

    let folder = sample_folder("git-staging-groups");
    let mut app = app_with(&folder, false);
    let root = app.editor.root().unwrap().to_path_buf();
    let status = Status {
        entries: [
            ("src/added.rs", Some(Change::Added), None),
            ("src/modified.rs", None, Some(Change::Modified)),
            (
                "src/partial.rs",
                Some(Change::Modified),
                Some(Change::Modified),
            ),
            ("src/untracked.rs", None, Some(Change::Untracked)),
            ("src/conflict.rs", None, Some(Change::Conflicted)),
        ]
        .into_iter()
        .map(|(path, staged, unstaged)| Entry {
            path: root.join(path),
            from: None,
            staged,
            unstaged,
            is_dir: false,
            is_submodule: false,
        })
        .collect(),
        ..Status::default()
    };
    app.git.root = Some(root);
    app.git.status = Some(status.clone());
    app.settings_toggle(Setting::GitStagingArea);

    let rows = app.commit_rows();
    assert_eq!(rows.group(Staged), [0, 2]);
    assert_eq!(rows.group(Changes), [1, 2, 3]);
    assert_eq!(rows.group(Conflicts), [4]);
    assert!(rows.group(Untracked).is_empty());

    // 显式切回勾选式会重新分组，但不能改动暂存区或工作区的状态。
    app.settings_toggle(Setting::GitStagingArea);
    let rows = app.commit_rows();
    assert!(rows.group(Staged).is_empty());
    assert_eq!(rows.group(Changes), [0, 1, 2]);
    assert_eq!(rows.group(Untracked), [3]);
    assert_eq!(app.git.status.as_ref(), Some(&status));

    std::fs::remove_dir_all(&folder).unwrap();
}

/// 普通提交文案放不下第二个按钮，换成较短的 ⌥ 文案却能放下。动作不应随文案或动画改变。
#[test]
fn holding_alt_keeps_the_commit_and_push_action_at_the_width_boundary() {
    let mut app = blank_app(false);
    app.git.status = Some(Status {
        entries: vec![Entry {
            path: PathBuf::from("main.rs"),
            from: None,
            staged: None,
            unstaged: Some(Change::Modified),
            is_dir: false,
            is_submodule: false,
        }],
        ..Status::default()
    });
    app.config.git_generate_commit_message = Some(true);
    app.layout.sidebar.w = 270.0;
    let mut labels = CommitLabels {
        button: 80.0,
        push: 70.0,
        ..CommitLabels::default()
    };
    app.set_commit_labels(labels);
    app.pointer.modifiers = winit::keyboard::ModifiersState::ALT;
    assert!(app.commit_pushes());
    labels.alternate = Some(50.0);
    app.set_commit_labels(labels);
    assert!(app.commit_pushes());

    // 刚好能并排时，仍在过渡的旧宽度不能挤掉推送按钮，也不能和它重叠。
    app.layout.sidebar.w += 30.0;
    app.git.commit.button_motion = Some((150.0, animation::Clock::new(animation::TREE_ANIMATION)));
    let parts = app.commit_parts();
    let push = parts.push.unwrap();
    assert!(parts.commit.right() <= push.x && push.right() <= parts.generate.unwrap().x);
    assert!(!app.commit_pushes());
    app.layout.sidebar.w -= 30.0;
    app.pointer.modifiers = Default::default();
    assert!(!app.commit_pushes());
}
