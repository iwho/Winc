use super::*;

// Both records carry the same scope. The acceptance deliberately uses a
// different verdict field so it cannot generate a self-review merge ticket.
#[derive(Deserialize, PartialEq)]
struct Scope {
    dispatch: String,
    session: String,
    sha: String,
    target: String,
    base: String,
}
#[derive(Deserialize)]
struct Reviewed {
    #[serde(flatten)]
    scope: Scope,
    acceptance: String,
}
#[derive(Deserialize)]
struct Acceptance {
    #[serde(flatten)]
    scope: Scope,
    accepted: bool,
    validation: String,
}

/// 仅在桌面快照中的两份回执与派工完全对应时签发。
pub struct ReviewedBase {
    pub(super) base: String,
    pub(super) binding: String,
    pub(super) ticket: String,
    pub(super) worktree: PathBuf,
}

impl Ticket {
    /// 独立审查和架构师验收共同确认的目标提交。缺少凭据时禁止自动处理代码。
    pub fn reviewed_base(
        &self,
        item: &BotItemRecord,
        s: &crate::RuntimeSnapshot,
    ) -> Option<ReviewedBase> {
        let binding = self.binding(item, s)?;
        let review = s.items.iter().find(|r| r.id == self.review)?;
        let r: Reviewed = serde_json::from_str(&review.note).ok()?;
        let a = s.items.iter().find(|a| a.id == r.acceptance)?;
        let proof: Acceptance = serde_json::from_str(&a.note).ok()?;
        let d = s
            .dispatches
            .iter()
            .find(|d| Some(&d.worktree) == item.worktree.as_ref())?;
        (item.from_bot != item.to_bot
            && d.error_code.is_none()
            && !a.id.trim().is_empty()
            && !review.id.trim().is_empty()
            && self.proof.risk == "low"
            && s.projects.iter().any(|p| p.root == self.repo)
            && s.bots
                .iter()
                .any(|b| b.id == item.from_bot && b.workspace_dir.as_ref() == Some(&self.repo))
            && s.bots.iter().any(|b| b.id == item.to_bot)
            && a.kind == BotItemKind::Task
            && a.status == crate::BotItemStatus::Done
            && a.verdict == Some(BotItemVerdict::Pass)
            && a.from_bot == item.from_bot
            && a.to_bot == item.from_bot
            && a.branch == item.branch
            && a.worktree == item.worktree
            && a.updated_at >= d.updated_at
            && review.updated_at >= d.updated_at
            && proof.accepted
            && !proof.validation.trim().is_empty()
            && proof.scope == r.scope
            && r.scope.dispatch == d.id
            && r.scope.session == d.session_id
            && r.scope.sha == self.proof.sha
            && r.scope.target == self.target
            && r.scope.base.len() == self.proof.sha.len()
            && r.scope.base.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some(ReviewedBase {
            base: r.scope.base,
            binding,
            ticket: serde_json::to_string(self).ok()?,
            worktree: d.worktree.clone(),
        })
    }
}

fn ordinary(line: &str) -> bool {
    !line.is_empty()
        && line
            .chars()
            .all(|c| c.is_alphanumeric() || " .,!?:，。！？：、_-()（）".contains(c))
}

fn sensitive(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "permission",
        "auth",
        "access",
        "security",
        "protocol",
        "credential",
        "token",
        "secret",
        "password",
        "approval",
        "sandbox",
        "build",
        "deploy",
        "权限",
        "密码",
        "授权",
        "协议",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

fn translation(line: &str) -> bool {
    line.split_once('=').is_some_and(|(key, value)| {
        !key.trim().is_empty()
            && key
                .trim()
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            && ordinary(value.trim())
    })
}

fn style(line: &str) -> bool {
    if line == "}"
        || line
            .strip_prefix('.')
            .and_then(|s| s.strip_suffix('{'))
            .is_some_and(|s| ordinary(s.trim()) && !s.trim().contains(['(', ')']))
    {
        return true;
    }
    let Some((key, v)) = line.strip_suffix(';').and_then(|l| l.split_once(':')) else {
        return false;
    };
    let v = v.trim();
    match key.trim() {
        "color" | "background-color" | "border-color" => v
            .strip_prefix('#')
            .is_some_and(|h| matches!(h.len(), 3 | 6) && h.bytes().all(|b| b.is_ascii_hexdigit())),
        "padding" | "margin" | "gap" | "border-radius" | "font-size" => v
            .strip_suffix("px")
            .and_then(|n| n.parse::<u8>().ok())
            .is_some_and(|n| (1..=64).contains(&n)),
        _ => false,
    }
}

fn local_line(line: &str) -> bool {
    let Some((left, right)) = line.split_once('=') else {
        return false;
    };
    matches!(
        left.trim(),
        "let padding"
            | "let width"
            | "let height"
            | "let margin"
            | "let gap"
            | "let radius"
            | "let spacing"
            | "let offset"
    ) && right
        .trim()
        .strip_suffix(';')
        .and_then(|n| n.parse::<u16>().ok())
        .is_some_and(|n| n <= 4096)
}

fn test_line(line: &str) -> bool {
    let simple =
        |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    line == "#[test]"
        || line == "}"
        || line
            .strip_prefix("fn test_")
            .and_then(|s| s.strip_suffix("() {"))
            .is_some_and(simple)
        || line
            .strip_prefix("assert_eq!(")
            .and_then(|s| s.strip_suffix(");"))
            .and_then(|s| s.split_once(','))
            .is_some_and(|(expr, value)| {
                value.trim().parse::<u32>().is_ok()
                    && (simple(expr)
                        || expr
                            .strip_suffix(')')
                            .and_then(|s| s.split_once('('))
                            .is_some_and(|(f, arg)| {
                                matches!(f, "width" | "height" | "add" | "sum" | "clamp_width")
                                    && arg.split(',').all(|n| n.trim().parse::<u32>().is_ok())
                            }))
            })
}

pub(super) fn allowed(name: &str, patch: &str, reviewed: bool, budget: &mut usize) -> bool {
    if sensitive(name) {
        return false;
    }
    let path = name.strip_prefix("crates/winc-i18n/").unwrap_or(name);
    let check: fn(&str) -> bool = if path.starts_with("locales/") && path.ends_with(".ftl") {
        translation
    } else if (name.starts_with("styles/") || name.starts_with("assets/styles/"))
        && name.ends_with(".css")
    {
        style
    } else if reviewed
        && matches!(
            name,
            "src/layout.rs" | "src/view/layout.rs" | "src/view/spacing.rs"
        )
    {
        local_line
    } else if reviewed
        && name.starts_with("tests/")
        && !name[6..].contains('/')
        && name.ends_with(".rs")
        && name[6..].strip_suffix(".rs").is_some_and(|n| {
            matches!(
                n,
                "layout" | "math" | "spacing" | "format" | "render" | "ui"
            )
        })
    {
        test_line
    } else {
        return false;
    };
    let mut lines = patch.lines().skip_while(|l| !l.starts_with("@@ "));
    if lines.next().is_none() {
        return false;
    }
    let mut added = false;
    let mut test_stage = 0;
    let tests = name.starts_with("tests/");
    let layout = name.ends_with(".rs") && !tests;
    let mut replaced = std::collections::VecDeque::new();
    for line in lines {
        if line.starts_with("@@ ") && (test_stage != 0 || !replaced.is_empty()) {
            return false;
        }
        if line.starts_with("@@ ") || line.starts_with("\\ ") {
            continue;
        }
        let Some(value) = line.strip_prefix(['+', '-']) else {
            return false;
        };
        if *budget == 0
            || value.len() > 240
            || sensitive(value)
            || (!value.trim().is_empty() && !check(value.trim()))
            || (name.ends_with(".rs") && name.starts_with("tests/") && line.starts_with('-'))
        {
            return false;
        }
        if tests && !value.trim().is_empty() {
            test_stage = match (test_stage, value.trim()) {
                (0, "#[test]") => 1,
                (1, l) if l.starts_with("fn test_") => 2,
                (2 | 3, l) if l.starts_with("assert_eq!(") => 3,
                (3, "}") => 0,
                _ => return false,
            }
        }
        if layout {
            let Some((variable, _)) = value.split_once('=') else {
                return false;
            };
            if line.starts_with('-') {
                replaced.push_back(variable)
            } else if replaced.pop_front() != Some(variable) {
                return false;
            }
        }
        *budget -= 1;
        added |= line.starts_with('+') && !value.trim().is_empty();
    }
    added && test_stage == 0 && replaced.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn low_label_cannot_override_actual_diff() {
        for (path, line) in [
            ("build.rs", "let padding = 2;"),
            ("Cargo.toml", "x = y"),
            ("src/protocol.rs", "let padding = 2;"),
            ("src/permissions.rs", "let padding = 2;"),
            ("tests/layout.rs", "unsafe { danger() }"),
            ("tests/layout.rs", "}"),
            ("styles/ui.css", "color: url(https://example.org);"),
            ("locales/en.ftl", "permission = Allowed"),
            ("locales/en.ftl", "copy = { $variable }"),
            ("styles/ui.css", "@import 'remote';"),
        ] {
            let mut budget = 60;
            assert!(
                !allowed(path, &format!("@@ -1 +1 @@\n+{line}"), true, &mut budget),
                "{path}"
            );
        }
        let mut budget = 1;
        assert!(!allowed(
            "styles/ui.css",
            "@@ -1 +1 @@\n-color: #123;\n+color: #234;",
            false,
            &mut budget
        ));
    }
}
