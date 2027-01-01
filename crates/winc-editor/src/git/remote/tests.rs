//! `remote` 的测试：目录名的推导、远程列表的解析，以及在真实仓库中的初始化、克隆和远程管理。

use super::super::tests::fixtures::{Template, copy_template, remove_repo};
use super::super::tests::{git_with_shell, real_git};
use super::*;

/// 目录名必须是本机上单独的一个名称：克隆时拼接到所选的位置后，不能指向该位置之外，也不能
/// 被 `git` 当作选项。
#[test]
fn addresses_without_a_usable_name_give_none() {
    for url in [
        "",
        "..",
        "https://host/..",
        "https://host/.git",
        "x/--upload-pack=y",
    ] {
        assert_eq!(repository_dir_name(url), None, "{url}");
    }
    // Windows 上 `C:foo` 是驱动器上的相对路径；末尾的点和空格会被系统去掉。
    for (name, unix, windows) in [
        ("repo", true, true),
        ("a/b", false, false),
        (r"a\b", false, false),
        ("..", false, false),
        ("-x", false, false),
        ("C:foo", true, false),
        ("a<b", true, false),
        ("repo.", true, false),
        ("repo ", true, false),
    ] {
        let valid = if cfg!(windows) { windows } else { unix };
        assert_eq!(valid_dir_name(name), valid, "{name}");
    }
}

/// `ext` 协议能运行任意命令，克隆时必须被拒绝。
#[test]
fn cloning_refuses_the_ext_protocol() {
    let Some(git) = git_with_shell(Shell::with_vars(std::env::vars_os().collect())) else {
        return;
    };
    let dir = crate::test_util::scratch("remote-ext");
    let root = winc_config::files::canonicalize(&dir).unwrap();
    let marker = root.join("ran");
    let url = format!("ext::sh -c touch% {}", marker.display());
    let cancel = Cancel::default();
    assert!(
        git.clone_repository(&root, &url, "copy", &cancel, |_| {})
            .is_err()
    );
    assert!(!marker.exists());
    let _ = remove_repo(&dir);
}

/// 插件仓库地址只允许 HTTPS，测试中放开文件协议后浅克隆默认分支且不拉取标签。
#[test]
fn plugin_clone_requires_https_and_shallow_clones_when_file_is_enabled() {
    let Some(git) = git_with_shell(Shell::with_vars(std::env::vars_os().collect())) else {
        return;
    };
    let dir = crate::test_util::scratch("remote-plugin-clone");
    let root = winc_config::files::canonicalize(&dir).unwrap();
    let source = root.join("source");
    std::fs::create_dir(&source).unwrap();
    git.init(&source).unwrap();
    commit_first(&git, &source);
    git.operate(&source, &["tag", "v1.0.0"]).unwrap();
    git.operate(&source, &["branch", "extra"]).unwrap();
    commit_first(&git, &source);
    let expected_head = git.head_commit(&source, &Cancel::default()).unwrap();

    let file_url = if cfg!(windows) {
        format!("file:///{}", source.to_string_lossy().replace('\\', "/"))
    } else {
        format!("file://{}", source.display())
    };
    let cancel = Cancel::default();
    assert!(
        git.clone_plugin(&root, &file_url, "blocked", &cancel, |_| {})
            .is_err()
    );
    assert!(!root.join("blocked/.git").exists());

    let marker = root.join("ran");
    let ext_url = format!("ext::sh -c touch% {}", marker.display());
    assert!(
        git.clone_plugin(&root, &ext_url, "ext", &cancel, |_| {})
            .is_err()
    );
    assert!(!marker.exists());

    let head = git
        .clone_plugin_allowing_file(&root, &file_url, "shallow", &cancel, |_| {})
        .unwrap();
    assert_eq!(head, expected_head);
    let cloned = root.join("shallow");
    assert!(cloned.join(".git/shallow").is_file());
    assert!(git.tags(&cloned, &cancel).unwrap().is_empty());
    let branches = git.branches(&cloned, &cancel).unwrap();
    assert!(!branches.iter().any(|b| b.name.ends_with("extra")));

    let cancelled = Cancel::default();
    cancelled.cancel();
    assert!(
        git.clone_plugin_allowing_file(&root, &file_url, "cancelled", &cancelled, |_| {})
            .is_err()
    );
    assert!(!root.join("cancelled").exists());
    let _ = remove_repo(&dir);
}

/// Git 将 HTTPS 改写为 SSH 时只走无交互传输。用本机仓库应答，不连接外部主机。
#[cfg(unix)]
#[test]
fn plugin_https_rewrites_use_ssh_without_prompts() {
    let root = crate::test_util::scratch("plugin-ssh");
    let local = "https://local.invalid/plugin.git";
    let rewrite = format!("url.file://{}.insteadOf", root.display());
    let mut vars: Vec<_> = std::env::vars_os().collect();
    let ssh = r#"sh -c 'test "$SSH_ASKPASS" = false && test "$SSH_ASKPASS_REQUIRE" = force &&
        test "$GCM_INTERACTIVE" = never && exec git upload-pack "$TEST_REPO"'"#;
    for (key, value) in [
        ("GIT_CONFIG_COUNT", "3"),
        ("GIT_CONFIG_KEY_0", "url.git@winc.invalid:.insteadOf"),
        ("GIT_CONFIG_VALUE_0", "https://winc.invalid/"),
        ("GIT_CONFIG_KEY_1", rewrite.as_str()),
        ("GIT_CONFIG_VALUE_1", local),
        ("GIT_CONFIG_KEY_2", "protocol.file.allow"),
        ("GIT_CONFIG_VALUE_2", "always"),
        ("GIT_SSH_COMMAND", ssh),
        ("GIT_SSH_VARIANT", "ssh"),
    ] {
        vars.push((key.into(), value.into()));
    }
    vars.push(("TEST_REPO".into(), root.clone().into_os_string()));
    let Some(git) = git_with_shell(Shell::with_vars(vars)) else {
        return;
    };
    first_commit(&root);
    let cancel = Cancel::default();
    let url = "https://winc.invalid/plugin.git";
    let expected = git.head_commit(&root, &cancel).unwrap();
    assert_eq!(
        git.clone_plugin(&root, url, "copy", &cancel, |_| {})
            .unwrap(),
        expected
    );
    assert_eq!(
        git.plugin_remote_head(&root, url, &cancel).unwrap(),
        expected
    );
    let direct = "ssh://git@winc.invalid/plugin.git";
    assert!(git.plugin_remote_head(&root, direct, &cancel).is_err());
    // 系统已单独允许文件协议时，HTTPS 重写仍不能把插件来源切换到本地路径。
    assert!(git.plugin_remote_head(&root, local, &cancel).is_err());
    let _ = remove_repo(&root);
}

/// 回归：远程名来自仓库配置，以 `-` 开头时不能被当成 `git push` 的选项，否则能运行任意命令。
#[cfg(unix)]
#[test]
fn a_remote_name_is_never_parsed_as_an_option() {
    let Some(git) = git_with_shell(Shell::with_vars(std::env::vars_os().collect())) else {
        return;
    };
    let dir = crate::test_util::scratch("remote-option");
    let root = winc_config::files::canonicalize(&dir).unwrap();
    first_commit(&root);
    git.operate(&root, &["tag", "x"]).unwrap();

    // `--receive-pack` 被当成选项时，`refs/tags/x` 成了要推送到的本地仓库，脚本随之运行。
    let script = root.join("evil");
    winc_backend::testing::write_script(&script, "#!/bin/sh\ntouch ran\n");
    git.operate(&root, &["init", "--bare", "refs/tags/x"])
        .unwrap();
    let key = "remote.--receive-pack=./evil.url";
    git.operate(&root, &["config", key, "/nonexistent"])
        .unwrap();
    assert_eq!(git.default_remote(&root).unwrap(), "--receive-pack=./evil");

    assert!(git.push_tag(&root, "x").is_err());
    assert!(git.delete_remote_tag(&root, "x").is_err());
    assert!(!root.join("ran").exists());
    let _ = remove_repo(&dir);
}

#[test]
fn a_tag_can_be_pushed_and_deleted_from_the_remote() {
    let Some(git) = git_with_shell(Shell::with_vars(std::env::vars_os().collect())) else {
        return;
    };
    let dir = crate::test_util::scratch("remote-tag");
    let root = winc_config::files::canonicalize(&dir).unwrap();
    let source = root.join("source");
    std::fs::create_dir(&source).unwrap();
    first_commit(&source);
    git.operate(&source, &["tag", "x"]).unwrap();
    git.operate(&root, &["init", "--bare", "bare"]).unwrap();
    let bare = root.join("bare");
    let url = bare.to_str().unwrap();
    git.operate(&source, &["remote", "add", "--", "origin", url])
        .unwrap();

    let exists = || {
        git.operate(&bare, &["rev-parse", "--verify", "refs/tags/x"])
            .is_ok()
    };
    assert!(!exists());
    git.push_tag(&source, "x").unwrap();
    assert!(exists());
    git.delete_remote_tag(&source, "x").unwrap();
    assert!(!exists());
    let _ = remove_repo(&dir);
}

#[test]
fn a_remote_branch_can_be_deleted() {
    let Some(git) = git_with_shell(Shell::with_vars(std::env::vars_os().collect())) else {
        return;
    };
    let dir = crate::test_util::scratch("remote-branch-delete");
    let root = winc_config::files::canonicalize(&dir).unwrap();
    let source = root.join("source");
    std::fs::create_dir(&source).unwrap();
    git.operate(&source, &["init", "-b", "main"]).unwrap();
    commit_first(&git, &source);
    git.operate(&source, &["branch", "feat"]).unwrap();
    git.operate(&root, &["init", "--bare", "-b", "main", "bare"])
        .unwrap();
    let bare = root.join("bare");
    let url = bare.to_str().unwrap();
    git.operate(&source, &["remote", "add", "--", "origin", url])
        .unwrap();
    git.operate(&source, &["push", "-u", "origin", "main", "feat"])
        .unwrap();

    let exists = || {
        git.operate(&bare, &["rev-parse", "--verify", "refs/heads/feat"])
            .is_ok()
    };
    assert!(exists());
    // 同名标签不能让 `push --delete` 歧义：删除的是分支引用。
    git.operate(&source, &["tag", "feat"]).unwrap();
    git.operate(
        &source,
        &["push", "--end-of-options", "origin", "refs/tags/feat"],
    )
    .unwrap();
    git.delete_remote_branch(&source, "origin", "feat").unwrap();
    assert!(!exists());
    assert!(
        git.operate(&bare, &["rev-parse", "--verify", "refs/tags/feat"])
            .is_ok()
    );
    // 远程已无该分支：再删一次时改为 prune，不报错。
    git.delete_remote_branch(&source, "origin", "feat").unwrap();
    let _ = remove_repo(&dir);
}

fn first_commit(root: &Path) {
    copy_template(root, Template::FirstCommit, |dir| {
        let git = real_git().unwrap();
        git.init(dir).unwrap();
        commit_first(&git, dir);
    });
}

fn commit_first(git: &Git, root: &Path) {
    let commit = [
        "-c",
        "maintenance.auto=false",
        "-c",
        "gc.auto=0",
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--allow-empty",
        "-m",
        "first",
    ];
    git.operate(root, &commit).unwrap();
}
