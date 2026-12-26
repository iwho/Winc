//! Agent changes are checked against owned, adapter, shared, and cross-crate paths.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use crate::root;

#[derive(Debug, PartialEq, Eq)]
struct Options {
    scope: String,
    base: String,
    strict: bool,
    allow_adapter: bool,
    allow_cross_crate: bool,
    verbose: bool,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut options = Self {
            scope: String::new(),
            base: "HEAD".into(),
            strict: false,
            allow_adapter: false,
            allow_cross_crate: false,
            verbose: false,
        };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--scope" => options.scope = take(&mut args, "--scope")?,
                "--base" => options.base = take(&mut args, "--base")?,
                "--strict" => options.strict = true,
                "--allow-adapter" => options.allow_adapter = true,
                "--allow-cross-crate" => options.allow_cross_crate = true,
                "--verbose" => options.verbose = true,
                other if other.starts_with("--scope=") => {
                    options.scope = other["--scope=".len()..].to_owned();
                }
                other if other.starts_with("--base=") => {
                    options.base = other["--base=".len()..].to_owned();
                }
                other => return Err(format!("boundary 不认识参数 {other}")),
            }
        }
        if options.scope.is_empty() {
            return Err(boundary_usage());
        }
        Ok(options)
    }
}

fn take(args: &mut std::slice::Iter<'_, String>, name: &str) -> Result<String, String> {
    args.next()
        .cloned()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{name} 后面要跟值"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Category {
    Owned,
    Adapter,
    Shared,
    Cross,
}

/// Checks Agent-scoped edits against the repository boundary policy.
///
/// `HEAD` is the default base, so the command checks staged, unstaged, and
/// untracked files. A branch or commit passed with `--base` adds committed
/// changes to that comparison.
pub fn run(args: &[String]) -> Result<bool, String> {
    let options = Options::parse(args)?;
    let scope = match options.scope.as_str() {
        "agent" => Scope::Agent,
        "ade" => Scope::Ade,
        other => {
            return Err(format!("当前只定义了 agent 或 ade 作用域，收到 {other}"));
        }
    };
    let root = root();
    let merge_base = git_line(&root, &["merge-base", &options.base, "HEAD"])?;
    let files = changed_files(&root, &merge_base)?;
    let mut groups: BTreeMap<Category, Vec<&str>> = BTreeMap::new();
    for path in &files {
        groups
            .entry(classify_for(scope, path))
            .or_default()
            .push(path.as_str());
    }

    let get = |category| groups.get(&category).map(Vec::as_slice).unwrap_or(&[]);
    let owned = get(Category::Owned);
    let adapters = get(Category::Adapter);
    let shared = get(Category::Shared);
    let cross = get(Category::Cross);
    println!(
        "boundary: scope={} base={} merge-base={} changed={}",
        options.scope,
        options.base,
        &merge_base[..merge_base.len().min(12)],
        files.len()
    );
    println!(
        "  owned {}  adapter {}  shared {}  cross {}",
        owned.len(),
        adapters.len(),
        shared.len(),
        cross.len()
    );
    if options.verbose {
        print_paths("owned", owned);
        print_paths("shared", shared);
    }
    if !adapters.is_empty() {
        print_paths(
            if options.strict && !options.allow_adapter {
                "adapter (requires --allow-adapter)"
            } else {
                "adapter (review)"
            },
            adapters,
        );
    }
    if !cross.is_empty() {
        print_paths(
            if options.allow_cross_crate {
                "cross-crate (allowed)"
            } else {
                "cross-crate (requires --allow-cross-crate)"
            },
            cross,
        );
    }

    let (adapter_rejected, cross_rejected) = rejected(adapters.len(), cross.len(), &options);
    if adapter_rejected || cross_rejected {
        let mut reasons = Vec::new();
        if adapter_rejected {
            reasons.push("存在未显式允许的适配层修改");
        }
        if cross_rejected {
            reasons.push("存在未显式允许的跨 crate 修改");
        }
        return Err(format!(
            "{} 边界检查失败：{}",
            options.scope,
            reasons.join("；")
        ));
    }
    if adapters.is_empty() && cross.is_empty() {
        println!("boundary: PASS");
    } else {
        println!("boundary: PASS with review");
    }
    Ok(true)
}

fn boundary_usage() -> String {
    "用法：cargo xtask boundary --scope agent|ade [--base HEAD|提交] [--strict] [--allow-adapter] [--allow-cross-crate] [--verbose]".into()
}

fn rejected(adapter_count: usize, cross_count: usize, options: &Options) -> (bool, bool) {
    (
        options.strict && adapter_count > 0 && !options.allow_adapter,
        cross_count > 0 && !options.allow_cross_crate,
    )
}

fn changed_files(root: &Path, merge_base: &str) -> Result<BTreeSet<String>, String> {
    let tracked = git_paths(
        root,
        &["diff", "--name-only", "--no-renames", "-z", merge_base],
    )?;
    let untracked = git_paths(root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    Ok(tracked.into_iter().chain(untracked).collect())
}

fn git_line(root: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|error| format!("无法运行 git：{error}"))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(format!("git {} 失败：{}", args.join(" "), error.trim()));
    }
    let line =
        String::from_utf8(output.stdout).map_err(|error| format!("git 输出不是 UTF-8：{error}"))?;
    Ok(line.trim().to_owned())
}

fn git_paths(root: &Path, args: &[&str]) -> Result<BTreeSet<String>, String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|error| format!("无法运行 git：{error}"))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(format!("git {} 失败：{}", args.join(" "), error.trim()));
    }
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .filter_map(|part| std::str::from_utf8(part).ok())
        .map(str::to_owned)
        .collect())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    Agent,
    Ade,
}

fn classify_for(scope: Scope, path: &str) -> Category {
    match scope {
        Scope::Agent => classify(path),
        Scope::Ade => classify_ade(path),
    }
}

fn classify_ade(path: &str) -> Category {
    if ade_owned(path) {
        Category::Owned
    } else if shared(path) {
        Category::Shared
    } else if ade_adapter(path) {
        Category::Adapter
    } else {
        Category::Cross
    }
}

fn ade_owned(path: &str) -> bool {
    [
        "crates/winc-ade/",
        "crates/winc-ade-app/",
        "crates/winc-ade-runtime/",
        "crates/winc-agent/",
        "docs/architecture/ade-",
        "docs/architecture/agent-runtime.md",
    ]
    .iter()
    .any(|prefix| path == *prefix || path.starts_with(prefix))
}

fn ade_adapter(path: &str) -> bool {
    matches!(
        path,
        "crates/winc-app/src/shell.rs"
            | "crates/winc-app/src/ui_kit.rs"
            | "crates/winc-app/src/lib.rs"
            | "crates/winc-app/src/app.rs"
            | "crates/winc-app/src/winc.rs"
            | "crates/winc-app/src/winc/quit.rs"
            | "crates/winc-app/src/view.rs"
            | "crates/winc-app/src/app/lifecycle/events.rs"
            | "crates/winc-app/src/app/lifecycle/window.rs"
            | "crates/winc-app/src/app/lifecycle/startup.rs"
            | "crates/winc-app/src/app/input/mouse/target.rs"
            | "crates/winc-app/src/windows.rs"
            | "crates/winc-app/src/instance.rs"
            | "crates/winc-app/Cargo.toml"
    )
}

fn classify(path: &str) -> Category {
    if owned(path) {
        Category::Owned
    } else if shared(path) {
        Category::Shared
    } else if path.starts_with("crates/winc-app/src/")
        || path.starts_with("crates/winc-config/")
        || path.starts_with("crates/winc-i18n/")
    {
        Category::Adapter
    } else {
        Category::Cross
    }
}

fn owned(path: &str) -> bool {
    [
        "crates/winc-agent/",
        "crates/winc-app/src/agent/",
        "crates/winc-app/src/app/agent/",
        "crates/winc-app/src/view/agent/",
        "crates/winc-i18n/locales/en-US/agent.ftl",
        "crates/winc-i18n/locales/zh-CN/agent.ftl",
        "crates/winc-config/src/state/agent.rs",
        "crates/winc-app/src/app/agent.rs",
        "crates/winc-app/src/view/agent.rs",
        "crates/winc-app/src/app/snapshot/agent.rs",
        "crates/winc-app/src/icons/agent.rs",
        "docs/architecture/agent-runtime.md",
    ]
    .iter()
    .any(|prefix| path == *prefix || path.starts_with(prefix))
}

fn shared(path: &str) -> bool {
    [
        "AGENTS.md",
        ".cargo/",
        ".gitattributes",
        ".gitignore",
        "Cargo.toml",
        "Cargo.lock",
        "NOTICE",
        "README.md",
        "README.zh-CN.md",
        "docs/architecture/",
        "crates/winc-app/Cargo.toml",
        "xtask/",
        ".github/workflows/agent-",
        "release/",
    ]
    .iter()
    .any(|prefix| path == *prefix || path.starts_with(prefix))
}

fn print_paths(label: &str, paths: &[&str]) {
    if paths.is_empty() {
        return;
    }
    println!("  {label}:");
    for path in paths.iter().take(50) {
        println!("    {path}");
    }
    if paths.len() > 50 {
        println!("    … 另有 {} 个文件", paths.len() - 50);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_paths_are_classified_by_change_surface() {
        assert_eq!(
            classify("crates/winc-agent/src/protocol.rs"),
            Category::Owned
        );
        assert_eq!(
            classify("crates/winc-app/src/app/agent/panel.rs"),
            Category::Owned
        );
        assert_eq!(
            classify("crates/winc-app/src/app/input/mouse.rs"),
            Category::Adapter
        );
        assert_eq!(
            classify("crates/winc-config/src/config/fields.rs"),
            Category::Adapter
        );
        assert_eq!(
            classify("docs/architecture/context-map.md"),
            Category::Shared
        );
        assert_eq!(
            classify("crates/winc-editor/src/document.rs"),
            Category::Cross
        );
        assert_eq!(classify(".gitignore"), Category::Shared);
        assert_eq!(classify("crates/winc-app/Cargo.toml"), Category::Shared);
        assert_eq!(
            classify("crates/winc-i18n/locales/en-US/agent.ftl"),
            Category::Owned
        );
    }

    #[test]
    fn ade_paths_enforce_thin_adapter_whitelist() {
        assert_eq!(
            classify_for(Scope::Ade, "crates/winc-ade/src/main.rs"),
            Category::Owned
        );
        assert_eq!(
            classify_for(Scope::Ade, "crates/winc-ade-app/src/lib.rs"),
            Category::Owned
        );
        assert_eq!(
            classify_for(Scope::Ade, "crates/winc-ade-runtime/src/lib.rs"),
            Category::Owned
        );
        assert_eq!(
            classify_for(Scope::Ade, "crates/winc-agent/src/lib.rs"),
            Category::Owned
        );
        assert_eq!(
            classify_for(Scope::Ade, "crates/winc-app/src/shell.rs"),
            Category::Adapter
        );
        assert_eq!(
            classify_for(Scope::Ade, "crates/winc-app/src/ui_kit.rs"),
            Category::Adapter
        );
        assert_eq!(
            classify_for(Scope::Ade, "crates/winc-app/src/winc.rs"),
            Category::Adapter
        );
        assert_eq!(
            classify_for(Scope::Ade, "crates/winc-config/src/config/fields.rs"),
            Category::Cross
        );
        assert_eq!(
            classify_for(Scope::Ade, "crates/winc-layout/src/settings.rs"),
            Category::Cross
        );
        assert_eq!(
            classify_for(Scope::Ade, "crates/winc-app/src/app/editor/editing.rs"),
            Category::Cross
        );
        assert_eq!(classify_for(Scope::Ade, "Cargo.toml"), Category::Shared);
    }

    #[test]
    fn options_require_a_scope_and_accept_escape_hatches() {
        let args = [
            "--scope=agent".to_owned(),
            "--base".to_owned(),
            "upstream/dev".to_owned(),
            "--strict".to_owned(),
            "--allow-adapter".to_owned(),
            "--allow-cross-crate".to_owned(),
            "--verbose".to_owned(),
        ];
        assert_eq!(
            Options::parse(&args).unwrap(),
            Options {
                scope: "agent".into(),
                base: "upstream/dev".into(),
                strict: true,
                allow_adapter: true,
                allow_cross_crate: true,
                verbose: true,
            }
        );
        assert!(Options::parse(&[]).is_err());
        assert!(Options::parse(&["--base".into(), "HEAD".into()]).is_err());
    }

    #[test]
    fn strict_adapters_and_cross_crate_files_need_explicit_flags() {
        let mut options = Options {
            scope: "agent".into(),
            base: "HEAD".into(),
            strict: true,
            allow_adapter: false,
            allow_cross_crate: false,
            verbose: false,
        };
        assert_eq!(rejected(1, 0, &options), (true, false));
        assert_eq!(rejected(0, 1, &options), (false, true));
        options.allow_adapter = true;
        options.allow_cross_crate = true;
        assert_eq!(rejected(1, 1, &options), (false, false));
        options.strict = false;
        options.allow_adapter = false;
        assert_eq!(rejected(1, 0, &options), (false, false));
    }
}
