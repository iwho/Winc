//! Stable v2 messages used by the Codex integration.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::*;

pub(super) const MAX_MESSAGE: usize = 256 * 1024;
pub(super) const MAX_OUTPUT: usize = 24 * 1024;
const MAX_REVIEW: usize = 24 * 1024;
const MAX_FILES: usize = 256;
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(300);

pub(super) fn append(text: &mut String, value: &str, limit: usize) {
    text.push_str(crate::prefix(value, limit.saturating_sub(text.len())));
}

fn turn_input(text: String, images: &[std::sync::Arc<[u8]>]) -> Vec<Value> {
    let mut input = Vec::new();
    if !text.is_empty() || images.is_empty() {
        input.push(json!({"type": "text", "text": text, "text_elements": []}));
    }
    const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for image in images {
        let mut url = String::with_capacity(22 + image.len().div_ceil(3) * 4);
        url.push_str("data:image/png;base64,");
        for chunk in image.chunks(3) {
            let bits = chunk
                .iter()
                .fold(0_u32, |bits, &byte| bits << 8 | u32::from(byte))
                << (8 * (3 - chunk.len()));
            for index in 0..4 {
                url.push(if index <= chunk.len() {
                    char::from(BASE64[((bits >> (18 - index * 6)) & 63) as usize])
                } else {
                    '='
                });
            }
        }
        input.push(json!({"type": "image", "url": url}));
    }
    input
}

fn bounded(value: &str, limit: usize) -> String {
    crate::prefix(value, limit).to_owned()
}

fn rate_limits(value: &Value) -> Vec<RateLimitWindow> {
    let bucket = value["rateLimitsByLimitId"]
        .get("codex")
        .unwrap_or(&value["rateLimits"]);
    ["primary", "secondary"]
        .into_iter()
        .filter_map(|key| {
            let window = &bucket[key];
            let used = window["usedPercent"].as_f64()?;
            Some(RateLimitWindow {
                minutes: window["windowDurationMins"].as_u64()?,
                remaining: (100.0 - used).clamp(0.0, 100.0),
                resets_at: window["resetsAt"].as_u64(),
            })
        })
        .collect()
}

fn string(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn key(params: &Value) -> Option<TurnKey> {
    Some(TurnKey {
        session: string(&params["threadId"])?,
        turn: string(&params["turnId"])?,
    })
}

fn session(thread: &Value) -> Option<Session> {
    Some(Session {
        id: string(&thread["id"])?,
        cwd: PathBuf::from(thread["cwd"].as_str()?),
        title: bounded(
            thread["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
                .or(thread["preview"].as_str())
                .unwrap_or_default(),
            512,
        ),
        model: string(&thread["model"]),
        effort: string(&thread["reasoningEffort"]),
        updated_at: crate::parse_timestamp_secs(&thread["updatedAt"])
            .or_else(|| crate::parse_timestamp_secs(&thread["createdAt"])),
    })
}

fn model(value: &Value) -> Option<Model> {
    let id = string(&value["model"])?;
    Some(Model {
        name: string(&value["displayName"]).unwrap_or_else(|| id.clone()),
        id,
        efforts: array(&value["supportedReasoningEfforts"])
            .iter()
            .filter_map(|effort| string(&effort["reasoningEffort"]))
            .collect(),
        default_effort: string(&value["defaultReasoningEffort"]),
        is_default: value["isDefault"] == true,
    })
}

fn skills(result: &Value) -> Vec<SlashCommand> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |entry: &Value| {
        if out.len() >= 256 || entry["enabled"].as_bool() == Some(false) {
            return;
        }
        let Some(raw) = entry["name"].as_str() else {
            return;
        };
        let name = raw.trim().trim_start_matches(['$', '/']);
        if name.is_empty() || name.chars().any(char::is_whitespace) {
            return;
        }
        let name = bounded(name, 128);
        if !seen.insert(name.to_ascii_lowercase()) {
            return;
        }
        let description = entry["shortDescription"]
            .as_str()
            .or_else(|| entry["interface"]["shortDescription"].as_str())
            .or_else(|| entry["description"].as_str())
            .map(str::trim)
            .unwrap_or_default();
        out.push(SlashCommand {
            name,
            description: bounded(description, 512),
            input_hint: None,
        });
    };
    for entry in array(&result["data"]) {
        if let Some(nested) = entry["skills"].as_array() {
            for item in nested {
                push(item);
            }
        } else {
            push(entry);
        }
    }
    for item in array(&result["skills"]) {
        push(item);
    }
    out
}

fn changes(value: &Value) -> (Vec<PathBuf>, String, Vec<Option<LineChanges>>) {
    let mut paths = Vec::new();
    let mut patch = String::new();
    let mut stats = Vec::new();
    for change in array(value).iter().take(MAX_FILES) {
        if let Some(path) = change["path"].as_str() {
            paths.push(PathBuf::from(path));
            stats.push(line_changes(change));
            append(&mut patch, path, MAX_OUTPUT);
            append(&mut patch, "\n", MAX_OUTPUT);
        }
        let raw = change["diff"].as_str().unwrap_or_default();
        let formatted;
        let body = match change["kind"]["type"].as_str() {
            Some("add") if !crate::diff::is_unified_diff(raw) => {
                formatted = crate::diff::format_added(raw);
                formatted.as_str()
            }
            Some("delete") if !crate::diff::is_unified_diff(raw) => {
                formatted = crate::diff::format_deleted(raw);
                formatted.as_str()
            }
            _ => raw,
        };
        append(&mut patch, body, MAX_OUTPUT);
        if !body.ends_with('\n') {
            append(&mut patch, "\n", MAX_OUTPUT);
        }
    }
    (paths, patch, stats)
}

fn line_changes(change: &Value) -> Option<LineChanges> {
    let patch = change["diff"].as_str()?;
    let mut stat = LineChanges::default();
    match change["kind"]["type"].as_str()? {
        "add" => stat.added = patch.lines().count(),
        "delete" => stat.removed = patch.lines().count(),
        "update" => {
            let mut in_hunk = false;
            for line in patch.lines() {
                match line.as_bytes().first() {
                    Some(b'@') if line.starts_with("@@ ") => in_hunk = true,
                    Some(b'+') if in_hunk => stat.added += 1,
                    Some(b'-') if in_hunk => stat.removed += 1,
                    Some(b' ' | b'\\') if in_hunk => {}
                    _ => in_hunk = false,
                }
            }
        }
        _ => return None,
    }
    Some(stat)
}

fn is_commentary(value: &Value) -> bool {
    value["type"] == "agentMessage" && value["phase"] == "commentary"
}

fn is_winc_bot_context(part: &Value) -> bool {
    if part["type"] != "text" || !array(&part["text_elements"]).is_empty() {
        return false;
    }
    let Some(text) = part["text"].as_str() else {
        return false;
    };
    let is_mentions = |text: &str| {
        text.starts_with("<mentioned_bots>\n<bot name=\"")
            && text.ends_with("\n</bot>\n</mentioned_bots>")
    };
    if let Some(bot) = text.strip_prefix("<bot_system_instructions>\n") {
        bot.ends_with("\n</bot_system_instructions>")
            || bot
                .match_indices("\n</bot_system_instructions>\n\n")
                .any(|(index, separator)| is_mentions(&bot[index + separator.len()..]))
    } else {
        is_mentions(text)
    }
}

fn item(value: &Value) -> Option<Item> {
    let id = string(&value["id"])?;
    let mut text = String::new();
    let mut output = String::new();
    let mut files = Vec::new();
    let mut file_stats = Vec::new();
    let mut cwd = None;
    let mut exit_code = None;
    let mut duration_ms = None;
    let kind = match value["type"].as_str()? {
        "userMessage" => {
            let mut parts = array(&value["content"]);
            // Winc sends Bot context separately, before the user's text part.
            // Older image-only turns lack that boundary and can be user-authored markup.
            if let Some((first, rest)) = parts.split_first()
                && is_winc_bot_context(first)
                && rest
                    .first()
                    .is_some_and(|part| part["type"] == "text" && part["text"].is_string())
            {
                parts = rest;
            }
            for part in parts {
                if let Some(part) = part["text"].as_str() {
                    append(&mut text, part, MAX_MESSAGE);
                }
            }
            ItemKind::User
        }
        "agentMessage" | "plan" => {
            text = bounded(value["text"].as_str().unwrap_or_default(), MAX_MESSAGE);
            if value["type"] == "plan" {
                ItemKind::Plan
            } else if is_commentary(value) {
                ItemKind::Commentary
            } else {
                ItemKind::Message
            }
        }
        "enteredReviewMode" => {
            text = bounded(value["review"].as_str().unwrap_or_default(), MAX_OUTPUT);
            ItemKind::Commentary
        }
        "exitedReviewMode" => {
            text = bounded(value["review"].as_str().unwrap_or_default(), MAX_MESSAGE);
            ItemKind::Message
        }
        "contextCompaction" => {
            text = bounded(value["text"].as_str().unwrap_or_default(), MAX_OUTPUT);
            ItemKind::Compaction
        }
        "commandExecution" => {
            text = bounded(value["command"].as_str().unwrap_or_default(), MAX_OUTPUT);
            output = bounded(
                value["aggregatedOutput"].as_str().unwrap_or_default(),
                MAX_OUTPUT,
            );
            cwd = value["cwd"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            exit_code = value["exitCode"]
                .as_i64()
                .or_else(|| value["exit_code"].as_i64())
                .and_then(|v| i32::try_from(v).ok());
            duration_ms = value["durationMs"]
                .as_u64()
                .or_else(|| value["duration_ms"].as_u64());
            command_kind(&value["commandActions"], &text)
        }
        "fileChange" => {
            (files, output, file_stats) = changes(&value["changes"]);
            for path in &files {
                append(&mut text, &path.to_string_lossy(), MAX_OUTPUT);
                append(&mut text, "\n", MAX_OUTPUT);
            }
            ItemKind::FileChange
        }
        "mcpToolCall" | "dynamicToolCall" | "collabAgentToolCall" | "webSearch" => {
            text = bounded(
                value["tool"]
                    .as_str()
                    .or(value["query"].as_str())
                    .unwrap_or_default(),
                MAX_OUTPUT,
            );
            if let Some(server) = value["server"].as_str() {
                text = bounded(&format!("{server} / {text}"), MAX_OUTPUT);
            }
            if let Some(result) = [
                "error",
                "result",
                "agentsStates",
                "agentStatuses",
                "contentItems",
            ]
            .into_iter()
            .find_map(|name| value.get(name).filter(|v| !v.is_null()))
            {
                output = bounded(
                    &serde_json::to_string_pretty(result).unwrap_or_default(),
                    MAX_OUTPUT,
                );
            }
            if value["type"] == "collabAgentToolCall" {
                ItemKind::Subagent
            } else {
                ItemKind::Tool
            }
        }
        _ => return None,
    };
    Some(Item {
        id,
        kind,
        text,
        output,
        status: bounded(value["status"].as_str().unwrap_or_default(), 64),
        files,
        file_stats,
        cwd,
        exit_code,
        duration_ms,
    })
}

fn command_kind(actions: &Value, command: &str) -> ItemKind {
    let actions = array(actions);
    if !actions.is_empty() && actions.iter().all(|action| action["type"] == "read") {
        return ItemKind::Read;
    }
    if !actions.is_empty()
        && actions
            .iter()
            .all(|action| matches!(action["type"].as_str(), Some("search" | "listFiles")))
    {
        return ItemKind::Search;
    }
    let mut words = command.split_whitespace();
    match (words.next(), words.next()) {
        (Some("cargo" | "go" | "npm" | "pnpm" | "yarn" | "mvn"), Some("test"))
        | (Some("pytest" | "vitest" | "jest"), _) => ItemKind::Test,
        _ => ItemKind::Command,
    }
}

fn turn(session: &str, value: &Value) -> Option<Turn> {
    let status = match value["status"].as_str()? {
        "inProgress" => TurnStatus::Running,
        "completed" => TurnStatus::Completed,
        "interrupted" => TurnStatus::Interrupted,
        "failed" => TurnStatus::Failed,
        _ => return None,
    };
    Some(Turn {
        key: TurnKey {
            session: session.to_owned(),
            turn: string(&value["id"])?,
        },
        status,
        items: array(&value["items"]).iter().filter_map(item).collect(),
    })
}

fn turns_page(session: &str, result: &Value) -> Option<(Vec<Turn>, Option<String>)> {
    let turns = result["data"]
        .as_array()?
        .iter()
        .rev()
        .filter_map(|value| turn(session, value))
        .collect();
    Some((turns, string(&result["nextCursor"])))
}

#[derive(Debug)]
pub(super) enum Reply {
    RateLimits,
    Initialize,
    Account,
    Session,
    ReadOnlyConfig,
    ReadOnlySession,
    Resume,
    Recent(Session),
    Older(String),
    History,
    Models,
    Skills,
    Send(String),
    Steer(TurnKey),
    Stop,
    Compact,
    RenameSession(String, String),
    ArchiveSession(String),
    ForkSession,
    Review(String),
}

struct PendingApproval {
    wire_id: Value,
    expires: Instant,
    turn: TurnKey,
    kind: ApprovalKind,
    permissions: Value,
    reviewable: bool,
    decisions: Vec<ApprovalDecision>,
    file: Option<(String, String, String)>,
}

#[derive(Default)]
pub(super) struct Protocol {
    approvals: HashMap<u64, PendingApproval>,
    loaded: HashSet<String>,
    read_only: HashSet<String>,
    commentary: HashSet<(TurnKey, String)>,
    // Some servers send the file item before its approval request, others publish a patch update.
    file_reviews: HashMap<(TurnKey, String), String>,
}

impl Protocol {
    pub(super) fn command(
        &mut self,
        id: u64,
        cmd: Command,
        root: &Path,
    ) -> Result<(Value, Option<Reply>), Failure> {
        let (method, params, reply) = match cmd {
            Command::NewSession | Command::NewBotSession(..) => (
                "thread/start",
                json!({"cwd": root, "approvalPolicy": "on-request", "approvalsReviewer": "user", "sandbox": "workspace-write"}),
                Reply::Session,
            ),
            Command::NewReadOnlySession => (
                "config/read",
                json!({"cwd": root, "includeLayers": false}),
                Reply::ReadOnlyConfig,
            ),
            Command::Resume(session) if !self.read_only.contains(&session) => (
                "thread/resume",
                json!({
                    "threadId": session, "cwd": root, "excludeTurns": true,
                    "approvalPolicy": "on-request", "approvalsReviewer": "user", "sandbox": "workspace-write",
                }),
                Reply::Resume,
            ),
            Command::Older { session, cursor } if self.loaded.contains(&session) => (
                "thread/turns/list",
                json!({"threadId": session, "cursor": cursor, "limit": 16, "sortDirection": "desc", "itemsView": "full"}),
                Reply::Older(session),
            ),
            Command::History(cursor) => (
                "thread/list",
                json!({"cwd": root, "limit": 25, "cursor": cursor}),
                Reply::History,
            ),
            Command::RateLimits => ("account/rateLimits/read", json!({}), Reply::RateLimits),
            Command::Models(cursor) => (
                "model/list",
                json!({"cursor": cursor, "includeHidden": false}),
                Reply::Models,
            ),
            Command::Skills => (
                "skills/list",
                json!({"cwds": [root], "forceReload": false}),
                Reply::Skills,
            ),
            Command::Send {
                session,
                text,
                context,
                workspace_binding,
                images,
                model,
                effort,
                permissions,
                plan_mode,
            } if self.loaded.contains(&session) => {
                use crate::PermissionMode;
                let (approval, reviewer, sandbox, wire_text) = if self.read_only.contains(&session)
                {
                    (
                        "never",
                        "user",
                        json!({"type": "readOnly", "networkAccess": false}),
                        format!(
                            "Answer the user's question about the code. Use read-only inspection when needed. Do not perform changes.\n\n{text}"
                        ),
                    )
                } else if plan_mode {
                    let wire_text = if text.trim().is_empty() {
                        "Plan mode: analyze the workspace and propose a clear step-by-step plan without modifying files.".to_owned()
                    } else {
                        format!(
                            "Plan mode: analyze the workspace and propose a clear step-by-step plan without modifying files.\n\n{text}"
                        )
                    };
                    ("on-request", "user", json!({"type": "readOnly"}), wire_text)
                } else {
                    let (approval, reviewer) = match permissions {
                        PermissionMode::Ask => ("on-request", "user"),
                        PermissionMode::AutoReview => ("on-request", "auto_review"),
                        PermissionMode::FullAccess => ("never", "user"),
                    };
                    let sandbox = if permissions == PermissionMode::FullAccess {
                        json!({"type": "dangerFullAccess"})
                    } else {
                        let mut policy = json!({"type": "workspaceWrite", "networkAccess": false});
                        if let Some(home) = workspace_binding.and_then(|pair| crate::bound_home(root, pair))
                        {
                            policy["writableRoots"] = json!([home]);
                        }
                        policy
                    };
                    (approval, reviewer, sandbox, text)
                };
                let mut input = Vec::new();
                if let Some(ctx) = context.filter(|c| !c.trim().is_empty()) {
                    let part = json!({"type": "text", "text": ctx, "text_elements": []});
                    // Keep the body boundary when turn_input would send only images.
                    let needs_text_boundary =
                        wire_text.is_empty() && !images.is_empty() && is_winc_bot_context(&part);
                    input.push(part);
                    if needs_text_boundary {
                        input.extend(turn_input(String::new(), &[]));
                    }
                }
                input.extend(turn_input(wire_text, &images));
                (
                    "turn/start",
                    json!({
                        "threadId": session, "cwd": root, "model": model, "effort": effort,
                        "approvalPolicy": approval, "approvalsReviewer": reviewer,
                        "sandboxPolicy": sandbox,
                        "input": input,
                    }),
                    Reply::Send(session),
                )
            }
            Command::Steer { turn, text, images } if self.loaded.contains(&turn.session) => (
                "turn/steer",
                json!({
                    "threadId": turn.session, "expectedTurnId": turn.turn,
                    "input": turn_input(text, &images),
                }),
                Reply::Steer(turn),
            ),
            Command::Compact(session) if self.loaded.contains(&session) => (
                "thread/compact/start",
                json!({"threadId": session}),
                Reply::Compact,
            ),
            Command::RenameSession { session, title } => {
                let name = bounded(title.trim(), 256);
                (
                    "thread/name/set",
                    json!({"threadId": session, "name": name}),
                    Reply::RenameSession(session, name),
                )
            }
            Command::ArchiveSession(session) => (
                "thread/archive",
                json!({"threadId": session}),
                Reply::ArchiveSession(session),
            ),
            Command::ForkSession(session) if !self.read_only.contains(&session) => (
                "thread/fork",
                json!({
                    "threadId": session, "cwd": root,
                    "approvalPolicy": "on-request", "approvalsReviewer": "user",
                    "sandbox": "workspace-write",
                }),
                Reply::ForkSession,
            ),
            Command::Review { session, target }
                if self.loaded.contains(&session) && !self.read_only.contains(&session) =>
            {
                let target = match target {
                    ReviewTarget::UncommittedChanges => json!({"type": "uncommittedChanges"}),
                    ReviewTarget::BaseBranch(branch) => {
                        let branch = branch.trim();
                        if branch.is_empty() {
                            return Err(Failure::Rejected(-32602));
                        }
                        json!({
                            "type": "baseBranch",
                            "branch": bounded(branch, 256),
                        })
                    }
                    ReviewTarget::Custom(instructions) => {
                        let instructions = instructions.trim();
                        if instructions.is_empty() {
                            json!({"type": "uncommittedChanges"})
                        } else {
                            json!({
                                "type": "custom",
                                "instructions": bounded(instructions, MAX_MESSAGE),
                            })
                        }
                    }
                };
                (
                    "review/start",
                    json!({
                        "threadId": session,
                        "delivery": "inline",
                        "target": target,
                    }),
                    Reply::Review(session),
                )
            }
            Command::Stop(turn) if self.loaded.contains(&turn.session) => (
                "turn/interrupt",
                json!({"threadId": turn.session, "turnId": turn.turn}),
                Reply::Stop,
            ),
            Command::Approve { approval, decision } => {
                let pending = self
                    .approvals
                    .get(&approval)
                    .ok_or(Failure::Rejected(-32602))?;
                if Instant::now() >= pending.expires
                    || !pending.decisions.contains(&decision)
                    || decision.grants()
                        && (!pending.reviewable || self.read_only.contains(&pending.turn.session))
                {
                    return Err(Failure::Rejected(-32602));
                }
                let answer = match pending.kind {
                    ApprovalKind::Command | ApprovalKind::Files => {
                        json!({"decision": decision.wire()})
                    }
                    ApprovalKind::Permissions => {
                        let permissions = if decision.grants() {
                            pending.permissions.clone()
                        } else {
                            json!({})
                        };
                        let scope = if decision == ApprovalDecision::AcceptForSession {
                            "session"
                        } else {
                            "turn"
                        };
                        json!({"permissions": permissions, "scope": scope})
                    }
                };
                return Ok((json!({"id": pending.wire_id, "result": answer}), None));
            }
            _ => return Err(Failure::Rejected(-32602)),
        };
        Ok((request(id, method, params), Some(reply)))
    }

    pub(super) fn start_read_only(id: u64, result: &Value, root: &Path) -> Option<Value> {
        let config = result["config"].as_object()?;
        let mut overrides = serde_json::Map::new();
        for section in ["mcp_servers", "plugins"] {
            if let Some(entries) = config.get(section).and_then(Value::as_object) {
                let disabled = entries.keys().map(|name| {
                    // The App Server validates the transport even for disabled servers.
                    let entry = if section == "mcp_servers" {
                        json!({"enabled": false, "command": "winc-disabled-mcp"})
                    } else {
                        json!({"enabled": false})
                    };
                    (name.clone(), entry)
                });
                overrides.insert(section.into(), Value::Object(disabled.collect()));
            }
        }
        overrides.insert(
            "features".into(),
            json!({
                "apps": false, "codex_hooks": false, "multi_agent": false,
                "multi_agent_v2": {"enabled": false}, "plugins": false
            }),
        );
        Some(request(
            id,
            "thread/start",
            json!({
                "cwd": root, "approvalPolicy": "never", "sandbox": "read-only",
                "ephemeral": true, "config": overrides,
            }),
        ))
    }

    pub(super) fn reply(
        &mut self,
        id: u64,
        reply: Reply,
        result: &Value,
        root: &Path,
    ) -> Option<Event> {
        Some(match reply {
            Reply::Initialize => return None,
            Reply::Account => Event::Ready {
                login_required: result["requiresOpenaiAuth"] == true && result["account"].is_null(),
            },
            Reply::Session | Reply::ReadOnlySession => {
                let read_only = matches!(reply, Reply::ReadOnlySession);
                if read_only
                    && (result["thread"]["ephemeral"] != true
                        || result["approvalPolicy"] != "never"
                        || result["sandbox"]["type"] != "readOnly")
                {
                    return None;
                }
                let session = self.opened(result, root)?;
                if read_only {
                    self.read_only.insert(session.id.clone());
                }
                Event::SessionOpened(id, session, Vec::new(), None)
            }
            Reply::ReadOnlyConfig => return None,
            Reply::Recent(session) => {
                let (turns, next) = turns_page(&session.id, result)?;
                Event::SessionOpened(id, session, turns, next)
            }
            Reply::Older(session) => {
                let (turns, next) = turns_page(&session, result)?;
                Event::Older(id, session, turns, next)
            }
            Reply::Resume | Reply::ForkSession => return None,
            Reply::History => {
                let sessions: Vec<_> = array(&result["data"])
                    .iter()
                    .filter_map(session)
                    .filter(|session| same_root(&session.cwd, root))
                    .collect();
                Event::History(id, sessions, string(&result["nextCursor"]))
            }
            Reply::RateLimits => Event::RateLimits(rate_limits(result)),
            Reply::Models => Event::Models(
                id,
                array(&result["data"]).iter().filter_map(model).collect(),
                string(&result["nextCursor"]),
            ),
            Reply::Skills => Event::Skills(id, skills(result)),
            Reply::Send(session) => {
                let turn = turn(&session, &result["turn"])?;
                Event::TurnStarted(Some(id), turn.key)
            }
            Reply::Steer(turn) => {
                if result["turnId"].as_str() != Some(&turn.turn) {
                    return None;
                }
                Event::Steered(id, turn.session)
            }
            Reply::Stop | Reply::Compact => Event::Acknowledged(id),
            Reply::RenameSession(session, title) => {
                Event::SessionTitle(session, (!title.is_empty()).then_some(title))
            }
            Reply::ArchiveSession(session) => {
                self.loaded.remove(&session);
                Event::SessionArchived(session)
            }
            Reply::Review(session) => {
                if let Some(turn) = turn(&session, &result["turn"]) {
                    Event::TurnStarted(Some(id), turn.key)
                } else {
                    Event::Acknowledged(id)
                }
            }
        })
    }

    pub(super) fn opened(&mut self, result: &Value, root: &Path) -> Option<Session> {
        let mut session = session(&result["thread"])?;
        if !same_root(&session.cwd, root) {
            return None;
        }
        session.model = string(&result["model"]).or(session.model);
        session.effort = string(&result["reasoningEffort"]).or(session.effort);
        self.loaded.insert(session.id.clone());
        Some(session)
    }

    pub(super) fn notification(&mut self, method: &str, params: &Value, events: &mut Vec<Event>) {
        if method == "serverRequest/resolved" {
            if let Some(id) = self
                .approvals
                .iter()
                .find_map(|(id, pending)| (pending.wire_id == params["requestId"]).then_some(*id))
            {
                self.approvals.remove(&id);
                events.push(Event::ApprovalResolved(id));
            }
            return;
        }
        let Some(session) = params["threadId"].as_str() else {
            return;
        };
        // Notifications may precede a start/resume response. Session IDs are still
        // carried on every event, and the editor only displays its loaded sessions.
        let event = match method {
            "thread/name/updated" => Event::SessionTitle(
                session.to_owned(),
                params["threadName"]
                    .as_str()
                    .map(|name| bounded(name, 1024)),
            ),
            "thread/archived" => {
                self.loaded.remove(session);
                Event::SessionArchived(session.to_owned())
            }
            "thread/compacted" => Event::Item(
                TurnKey {
                    session: session.to_owned(),
                    turn: string(&params["turnId"]).unwrap_or_else(|| "\0compact".into()),
                },
                Item {
                    id: "\0context-compaction".into(),
                    kind: ItemKind::Compaction,
                    text: String::new(),
                    output: String::new(),
                    status: "completed".into(),
                    files: Vec::new(),
                    file_stats: Vec::new(),
                    cwd: None,
                    exit_code: None,
                    duration_ms: None,
                },
                true,
            ),
            "turn/started" | "turn/completed" => {
                let Some(turn) = turn(session, &params["turn"]) else {
                    return;
                };
                if method == "turn/started" {
                    Event::TurnStarted(None, turn.key)
                } else {
                    self.commentary.retain(|(key, _)| key != &turn.key);
                    self.file_reviews.retain(|(key, _), _| key != &turn.key);
                    self.approvals.retain(|id, pending| {
                        if pending.turn == turn.key {
                            events.push(Event::ApprovalResolved(*id));
                            false
                        } else {
                            true
                        }
                    });
                    let error_value = &params["turn"]["error"];
                    let reason = parse_turn_error(error_value);
                    let message = error_value["message"].as_str();
                    if message.is_some() || reason != FailureReason::Other {
                        let output = match &reason {
                            FailureReason::QuotaExceeded {
                                retry_at: Some(hint),
                            } => hint.clone(),
                            _ => String::new(),
                        };
                        events.push(Event::Item(
                            turn.key.clone(),
                            Item {
                                id: "\0turn-error".into(),
                                kind: ItemKind::Error,
                                text: bounded(message.unwrap_or_default(), MAX_OUTPUT),
                                output,
                                status: reason.code().into(),
                                files: Vec::new(),
                                file_stats: Vec::new(),
                                cwd: None,
                                exit_code: None,
                                duration_ms: None,
                            },
                            true,
                        ));
                    }
                    Event::TurnEnded(turn.key, turn.status)
                }
            }
            "item/started" | "item/completed" => {
                let Some(key) = key(params) else {
                    return;
                };
                let value = &params["item"];
                let Some(mut item) = item(value) else {
                    return;
                };
                if item.kind == ItemKind::Commentary {
                    self.commentary.insert((key.clone(), item.id.clone()));
                } else if item.kind == ItemKind::Message
                    && self.commentary.contains(&(key.clone(), item.id.clone()))
                {
                    item.kind = ItemKind::Commentary;
                }
                if method == "item/started" && item.kind == ItemKind::FileChange {
                    self.remember_file_review(
                        &key,
                        &item.id,
                        &params["item"]["changes"],
                        &item.output,
                        events,
                    );
                }
                Event::Item(key, item, method == "item/completed")
            }
            "item/fileChange/patchUpdated" => {
                let (Some(key), Some(id)) = (key(params), string(&params["itemId"])) else {
                    return;
                };
                let (files, patch, _) = changes(&params["changes"]);
                self.remember_file_review(&key, &id, &params["changes"], &patch, events);
                Event::Files(key, id, files, patch)
            }
            "turn/plan/updated" => {
                let Some(turn) = key(params) else { return };
                let mut text = bounded(
                    params["explanation"].as_str().unwrap_or_default(),
                    MAX_OUTPUT,
                );
                for step in array(&params["plan"]) {
                    let marker = match step["status"].as_str() {
                        Some("completed") => "✓ ",
                        Some("inProgress") => "▸ ",
                        _ => "○ ",
                    };
                    if let Some(step) = step["step"].as_str() {
                        if !text.is_empty() {
                            append(&mut text, "\n", MAX_OUTPUT);
                        }
                        append(&mut text, marker, MAX_OUTPUT);
                        append(&mut text, step, MAX_OUTPUT);
                    }
                }
                Event::Item(
                    turn,
                    Item {
                        id: "\0turn-plan".into(),
                        kind: ItemKind::Plan,
                        text,
                        output: String::new(),
                        status: String::new(),
                        files: Vec::new(),
                        file_stats: Vec::new(),
                        cwd: None,
                        exit_code: None,
                        duration_ms: None,
                    },
                    false,
                )
            }
            "item/mcpToolCall/progress" => {
                let (Some(turn), Some(id), Some(message)) = (
                    key(params),
                    string(&params["itemId"]),
                    params["message"].as_str(),
                ) else {
                    return;
                };
                let mut output = bounded(message, MAX_OUTPUT);
                append(&mut output, "\n", MAX_OUTPUT);
                Event::Delta(turn, id, DeltaKind::Output, output)
            }
            "item/plan/delta" => {
                let (Some(turn), Some(id), Some(delta)) = (
                    key(params),
                    string(&params["itemId"]),
                    params["delta"].as_str(),
                ) else {
                    return;
                };
                Event::Delta(turn, id, DeltaKind::Plan, bounded(delta, MAX_MESSAGE))
            }
            "item/agentMessage/delta"
            | "item/commandExecution/outputDelta"
            | "item/fileChange/outputDelta" => {
                let (Some(key), Some(id), Some(delta)) = (
                    key(params),
                    string(&params["itemId"]),
                    params["delta"].as_str(),
                ) else {
                    return;
                };
                let (kind, limit) = if method == "item/agentMessage/delta" {
                    let kind = if self.commentary.contains(&(key.clone(), id.clone())) {
                        DeltaKind::Commentary
                    } else {
                        DeltaKind::Message
                    };
                    (kind, MAX_MESSAGE)
                } else {
                    (DeltaKind::Output, MAX_OUTPUT)
                };
                if let Some(Event::Delta(previous, item, target, text)) = events.last_mut()
                    && *previous == key
                    && *item == id
                    && *target == kind
                    && text.len() + delta.len() <= limit
                {
                    text.push_str(delta);
                    return;
                }
                Event::Delta(key, id, kind, bounded(delta, limit))
            }
            "account/rateLimits/updated" => Event::RateLimits(rate_limits(params)),
            "thread/tokenUsage/updated" => {
                let Some(key) = key(params) else { return };
                let usage = &params["tokenUsage"];
                Event::Tokens(
                    key,
                    usage["total"]["totalTokens"].as_u64().unwrap_or_default(),
                    usage["last"]["totalTokens"].as_u64().unwrap_or_default(),
                    usage["modelContextWindow"].as_u64(),
                )
            }
            _ => return,
        };
        events.push(event);
    }

    fn remember_file_review(
        &mut self,
        turn: &TurnKey,
        item: &str,
        changes: &Value,
        patch: &str,
        events: &mut Vec<Event>,
    ) {
        let file_updates = array(changes);
        let complete = !file_updates.is_empty()
            && file_updates.len() <= MAX_FILES
            && file_bytes(file_updates).is_some_and(|bytes| bytes <= MAX_OUTPUT)
            && !patch.trim().is_empty();
        let key = (turn.clone(), item.to_owned());
        if !complete {
            self.file_reviews.remove(&key);
        } else if self.file_reviews.len() < 256 || self.file_reviews.contains_key(&key) {
            self.file_reviews.insert(key, patch.to_owned());
        }
        for (&id, pending) in &mut self.approvals {
            let Some((target, root, reason)) = &pending.file else {
                continue;
            };
            if pending.turn != *turn || *target != item {
                continue;
            }
            let (details, reviewable) = file_approval(root, reason, complete.then_some(patch));
            pending.reviewable = reviewable;
            events.push(Event::Approval(Approval {
                id,
                turn: turn.clone(),
                item: item.to_owned(),
                kind: ApprovalKind::Files,
                details,
                command: None,
                reviewable,
                decisions: pending.decisions.clone(),
            }));
        }
    }

    pub(super) fn server_request(
        &mut self,
        local_id: u64,
        id: Value,
        method: &str,
        params: &Value,
        events: &mut Vec<Event>,
    ) -> Option<Value> {
        let kind = match method {
            "item/commandExecution/requestApproval" => ApprovalKind::Command,
            "item/fileChange/requestApproval" => ApprovalKind::Files,
            "item/permissions/requestApproval" => ApprovalKind::Permissions,
            _ => {
                return Some(
                    json!({"id": id, "error": {"code": -32601, "message": "Request unsupported by Winc"}}),
                );
            }
        };
        let (Some(turn), Some(item)) = (key(params), string(&params["itemId"])) else {
            return Some(
                json!({"id": id, "error": {"code": -32602, "message": "Invalid approval request"}}),
            );
        };
        if !self.loaded.contains(&turn.session) || self.approvals.len() >= 64 {
            return Some(
                json!({"id": id, "error": {"code": -32000, "message": "Approval unavailable"}}),
            );
        }
        if self.read_only.contains(&turn.session) {
            let result = match kind {
                ApprovalKind::Permissions => json!({"permissions": {}, "scope": "turn"}),
                _ => json!({"decision": "decline"}),
            };
            return Some(json!({"id": id, "result": result}));
        }
        let permission = &params["permissions"];
        let text_field = |value: &Value| {
            value
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| bounded(s, MAX_OUTPUT))
        };
        let json_field = |value: &Value| {
            if value.is_null() {
                None
            } else {
                serde_json::to_string_pretty(value)
                    .ok()
                    .filter(|s| !s.is_empty())
                    .map(|s| bounded(&s, MAX_OUTPUT))
            }
        };
        let (details, command, reviewable) = match kind {
            ApprovalKind::Command => {
                let display = json!({
                    "command": params["command"],
                    "kind": params["kind"],
                    "cwd": params["cwd"],
                    "networkApprovalContext": params["networkApprovalContext"],
                    "reason": params["reason"],
                    "additionalPermissions": params["additionalPermissions"],
                });
                let reviewable =
                    params["command"].is_string() || params["networkApprovalContext"].is_object();
                let command = CommandApproval {
                    command: text_field(&params["command"]),
                    kind: text_field(&params["kind"]),
                    cwd: text_field(&params["cwd"]),
                    reason: text_field(&params["reason"]),
                    network: json_field(&params["networkApprovalContext"]),
                    permissions: json_field(&params["additionalPermissions"]),
                };
                (
                    serde_json::to_string_pretty(&display).unwrap_or_default(),
                    Some(command),
                    reviewable,
                )
            }
            ApprovalKind::Files => {
                let patch = self.file_reviews.get(&(turn.clone(), item.clone()));
                let grant_root = params["grantRoot"].as_str().unwrap_or_default();
                let reason = params["reason"].as_str().unwrap_or_default();
                let (details, reviewable) =
                    file_approval(grant_root, reason, patch.map(String::as_str));
                (details, None, reviewable)
            }
            ApprovalKind::Permissions => (
                serde_json::to_string_pretty(permission).unwrap_or_default(),
                None,
                permission.is_object(),
            ),
        };
        let reviewable = reviewable && details.len() <= MAX_REVIEW;
        use ApprovalDecision::{Accept, AcceptForSession, Cancel, Decline};
        let decisions = match (kind, params["availableDecisions"].as_array()) {
            (ApprovalKind::Command, Some(values)) => values
                .iter()
                .filter_map(|value| {
                    [Accept, AcceptForSession, Decline, Cancel]
                        .into_iter()
                        .find(|decision| value.as_str() == Some(decision.wire()))
                })
                .collect::<Vec<_>>(),
            (ApprovalKind::Permissions, _) => vec![Accept, AcceptForSession, Decline],
            _ => vec![Accept, AcceptForSession, Decline, Cancel],
        };
        if decisions.is_empty()
            || !reviewable && !decisions.iter().any(|decision| !decision.grants())
        {
            return Some(
                json!({"id": id, "error": {"code": -32602, "message": "Approval cannot be reviewed"}}),
            );
        }
        self.approvals.insert(
            local_id,
            PendingApproval {
                wire_id: id,
                expires: Instant::now() + APPROVAL_TIMEOUT,
                turn: turn.clone(),
                kind,
                permissions: permission.clone(),
                reviewable,
                decisions: decisions.clone(),
                file: if kind == ApprovalKind::Files {
                    let root = params["grantRoot"].as_str().unwrap_or_default();
                    let reason = params["reason"].as_str().unwrap_or_default();
                    (root.len().saturating_add(reason.len()).saturating_add(2) <= MAX_REVIEW)
                        .then(|| (item.clone(), root.to_owned(), reason.to_owned()))
                } else {
                    None
                },
            },
        );
        events.push(Event::Approval(Approval {
            id: local_id,
            turn,
            item,
            kind,
            details: bounded(&details, MAX_REVIEW),
            command,
            reviewable,
            decisions,
        }));
        None
    }

    pub(super) fn expire_approvals(&mut self, now: Instant, events: &mut Vec<Event>) -> Vec<Value> {
        let mut replies = Vec::new();
        self.approvals.retain(|id, pending| {
            if now < pending.expires {
                return true;
            }
            replies.push(json!({
                "id": pending.wire_id,
                "error": {"code": -32000, "message": "Winc approval expired"},
            }));
            events.push(Event::ApprovalExpired(*id));
            false
        });
        replies
    }

    pub(super) fn remove_approval(&mut self, id: u64) {
        self.approvals.remove(&id);
    }
}

fn file_bytes(changes: &[Value]) -> Option<usize> {
    changes.iter().try_fold(0usize, |total, change| {
        let path = change["path"].as_str()?;
        let diff = change["diff"].as_str()?;
        Some(
            total
                .saturating_add(path.len())
                .saturating_add(diff.len())
                .saturating_add(2),
        )
    })
}

fn file_approval(root: &str, reason: &str, patch: Option<&str>) -> (String, bool) {
    let details = format!("{root}\n{reason}\n{}", patch.unwrap_or_default());
    let complete = patch.is_some() || !root.is_empty();
    let reviewable = complete && details.len() <= MAX_REVIEW;
    (bounded(&details, MAX_REVIEW), reviewable)
}

fn same_root(a: &Path, b: &Path) -> bool {
    a == b || (cfg!(windows) && winc_config::files::canonicalize(a).is_ok_and(|real| real == b))
}

const MAX_RETRY_AT: usize = 48;

/// Classifies a Codex `turn.error` JSON object into a safe, structured [`FailureReason`].
///
/// Only known error codes, numeric rejection codes, and bounded retry-time hints are
/// extracted. Raw server error bodies and tokens are never copied into the returned value.
pub fn parse_turn_error(error: &Value) -> FailureReason {
    let message = error["message"].as_str().unwrap_or_default();
    let retry_at = ["resetsAt", "resets_at", "retryAfter", "retry_after"]
        .into_iter()
        .find_map(|field| error[field].as_str().and_then(sanitize_retry_at))
        .or_else(|| extract_retry_at_from_message(message));

    if let Some(code) = extract_error_code_str(error)
        && let Some(reason) = classify_code_str(code, retry_at.clone())
    {
        return reason;
    }

    if let Some(info) = error
        .get("codexErrorInfo")
        .or_else(|| error.get("codex_error_info"))
        && let Some(reason) = classify_codex_error_info(info, retry_at.clone())
    {
        return reason;
    }

    if let Some(err_type) = error["type"].as_str()
        && let Some(reason) = classify_code_str(err_type, retry_at.clone())
    {
        return reason;
    }

    let lower = message.to_ascii_lowercase();
    if [
        "usage limit",
        "usage_limit",
        "rate limit",
        "rate_limit",
        "quota exceeded",
        "insufficient_quota",
        "too many requests",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return FailureReason::QuotaExceeded { retry_at };
    }
    if [
        "auth_required",
        "authentication required",
        "not logged in",
        "please log in",
        "sign in required",
        "unauthorized",
        "invalid api key",
        "invalid_api_key",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return FailureReason::AuthRequired;
    }

    if let Some(code) = error["code"].as_i64() {
        return FailureReason::Rejected(code);
    }

    FailureReason::Other
}

fn extract_error_code_str(error: &Value) -> Option<&str> {
    error["code"].as_str()
}

fn classify_codex_error_info(info: &Value, retry_at: Option<String>) -> Option<FailureReason> {
    if let Some(s) = info.as_str() {
        return classify_code_str(s, retry_at);
    }
    if let Some(obj) = info.as_object() {
        if let Some(s) = obj
            .get("type")
            .or_else(|| obj.get("code"))
            .and_then(Value::as_str)
            && let Some(reason) = classify_code_str(s, retry_at.clone())
        {
            return Some(reason);
        }
        for key in obj.keys() {
            if let Some(reason) = classify_code_str(key, retry_at.clone()) {
                return Some(reason);
            }
        }
    }
    None
}

fn classify_code_str(raw: &str, retry_at: Option<String>) -> Option<FailureReason> {
    let normalized = raw.trim().to_ascii_lowercase().replace('-', "_");
    match normalized.as_str() {
        "usage_limit_exceeded"
        | "usagelimitexceeded"
        | "usage_limit"
        | "rate_limit_exceeded"
        | "ratelimitexceeded"
        | "rate_limit"
        | "ratelimit"
        | "quota_exceeded"
        | "quotaexceeded"
        | "insufficient_quota" => Some(FailureReason::QuotaExceeded { retry_at }),
        "auth_required"
        | "authrequired"
        | "unauthorized"
        | "authentication_required"
        | "authentication_error"
        | "invalid_api_key"
        | "not_logged_in"
        | "login_required" => Some(FailureReason::AuthRequired),
        "executable_not_found" | "executablenotfound" => Some(FailureReason::ExecutableNotFound),
        _ => None,
    }
}

fn extract_retry_at_from_message(message: &str) -> Option<String> {
    let lower = message.to_ascii_lowercase();
    for marker in ["try again at ", "resets at ", "retry after "] {
        if let Some(idx) = lower.find(marker) {
            let after = &message[idx + marker.len()..];
            let end = after
                .char_indices()
                .find_map(|(i, ch)| {
                    if matches!(ch, ';' | '\n' | '\r' | ')' | ']' | '"') {
                        return Some(i);
                    }
                    if ch == '.' {
                        let next = after[i + 1..].chars().next();
                        if next.is_none_or(|n| !n.is_ascii_digit()) {
                            return Some(i);
                        }
                    }
                    None
                })
                .unwrap_or(after.len());
            if let Some(hint) = sanitize_retry_at(&after[..end]) {
                return Some(hint);
            }
        }
    }
    None
}

fn sanitize_retry_at(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches(['.', ',', ' ']);
    if trimmed.is_empty() || trimmed.len() > MAX_RETRY_AT {
        return None;
    }
    let has_digit = trimmed.bytes().any(|b| b.is_ascii_digit());
    let all_safe = trimmed.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b' ' | b':' | b'-' | b'/' | b'+' | b'.' | b',')
    });
    if has_digit && all_safe {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

pub(super) fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"id": id, "method": method, "params": params})
}

#[cfg(test)]
mod tests;
