//! `winc-aded` 回环 NDJSON IPC 编解码（零新依赖，复用 `winc_config::Json`）。
//!
//! 每条消息严格序列化为单行 UTF-8 JSON，并以 `\n` 结尾；单帧上限为 [`MAX_IPC_FRAME`]。

use std::collections::BTreeMap;
use std::path::PathBuf;

use winc_agent::{ApprovalDecision, ElicitationResponse, ElicitationValue, PermissionMode};
use winc_config::Json;

use crate::store::{PersistedState, STATE_SCHEMA_VERSION, decode_state, encode_state};
use crate::types::{
    BotItemKind, BotItemRecord, BotItemRequest, BotItemStatus, BotItemVerdict, DiffChange,
    DiffFileSummary, DiffReport, DispatchRecord, DispatchRequest, DispatchStatus, FileDiff,
    RuntimeCommand, RuntimeError, RuntimeEvent, RuntimeSnapshot, TranscriptEntry, TranscriptKind,
    WorktreeCheckSummary, WorktreeRecord, backend_from_key,
};

/// IPC 单帧最大 UTF-8 字节数（4 MiB）。
pub const MAX_IPC_FRAME: usize = 4 * 1024 * 1024;

/// 客户端发往 `winc-aded` 的协议消息。
#[derive(Debug, Clone)]
// Command payloads cross this boundary by value; keep the existing message API.
#[allow(clippy::large_enum_variant)]
pub enum ClientMessage {
    /// 握手鉴权消息。
    Hello {
        /// 发现文件中签发的随机令牌。
        token: String,
    },
    /// 投递一条 [`RuntimeCommand`]。
    Command(RuntimeCommand),
    /// 心跳保活。
    Ping,
    /// 显式请求守护进程优雅落盘退出。
    Shutdown,
}

/// `winc-aded` 发往客户端的协议消息。
#[derive(Debug, Clone)]
pub enum ServerMessage {
    /// 握手成功并返回当前最新快照。
    Welcome {
        /// 守护进程当前快照。
        snapshot: RuntimeSnapshot,
    },
    /// 广播运行时事件。
    Event(RuntimeEvent),
    /// 推送最新快照。
    Snapshot(RuntimeSnapshot),
    /// 错误提示。
    Error(String),
    /// 心跳回应。
    Pong,
}

/// 将 [`Json`] 编码为不含未转义换行的单行紧凑 JSON 字符串。
#[must_use]
pub fn to_compact_json(value: &Json) -> String {
    let mut out = String::new();
    write_compact(value, &mut out);
    out
}

fn write_compact(value: &Json, out: &mut String) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Number(n) => {
            if n.is_finite() {
                out.push_str(&n.to_string());
            } else {
                out.push_str("null");
            }
        }
        Json::String(s) => write_escaped_str(s, out),
        Json::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_compact(item, out);
            }
            out.push(']');
        }
        Json::Object(map) => {
            out.push('{');
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_escaped_str(k, out);
                out.push(':');
                write_compact(v, out);
            }
            out.push('}');
        }
    }
}

fn write_escaped_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            c if c.is_control() => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// 将 [`ClientMessage`] 编码为单行 JSON（不含末尾 `\n`）。
#[must_use]
pub fn encode_client_message(msg: &ClientMessage) -> String {
    let json = match msg {
        ClientMessage::Hello { token } => Json::object([
            ("op", Json::String("hello".to_owned())),
            ("token", Json::String(token.clone())),
        ]),
        ClientMessage::Command(cmd) => Json::object([
            ("op", Json::String("cmd".to_owned())),
            ("command", encode_command(cmd)),
        ]),
        ClientMessage::Ping => Json::object([("op", Json::String("ping".to_owned()))]),
        ClientMessage::Shutdown => Json::object([("op", Json::String("shutdown".to_owned()))]),
    };
    to_compact_json(&json)
}

/// 从单行 JSON 解码 [`ClientMessage`]。
///
/// # Errors
///
/// 当帧超限、JSON 非法或字段缺失时返回错误说明。
pub fn decode_client_message(line: &str) -> Result<ClientMessage, String> {
    if line.len() > MAX_IPC_FRAME {
        return Err("ipc frame exceeds limit".to_owned());
    }
    let json = Json::parse(line).ok_or_else(|| "invalid client json".to_owned())?;
    let op = req_str(&json, "op")?;
    match op {
        "hello" => Ok(ClientMessage::Hello {
            token: req_str(&json, "token")?.to_owned(),
        }),
        "cmd" => {
            let cmd = json
                .get("command")
                .ok_or_else(|| "missing command".to_owned())?;
            Ok(ClientMessage::Command(decode_command(cmd)?))
        }
        "ping" => Ok(ClientMessage::Ping),
        "shutdown" => Ok(ClientMessage::Shutdown),
        other => Err(format!("unknown client op: {other}")),
    }
}

/// 将 [`ServerMessage`] 编码为单行 JSON（不含末尾 `\n`）。
#[must_use]
pub fn encode_server_message(msg: &ServerMessage) -> String {
    let json = match msg {
        ServerMessage::Welcome { snapshot } => Json::object([
            ("op", Json::String("welcome".to_owned())),
            ("snapshot", encode_snapshot(snapshot)),
        ]),
        ServerMessage::Event(ev) => Json::object([
            ("op", Json::String("event".to_owned())),
            ("event", encode_event(ev)),
        ]),
        ServerMessage::Snapshot(snapshot) => Json::object([
            ("op", Json::String("snapshot".to_owned())),
            ("snapshot", encode_snapshot(snapshot)),
        ]),
        ServerMessage::Error(message) => Json::object([
            ("op", Json::String("error".to_owned())),
            ("message", Json::String(message.clone())),
        ]),
        ServerMessage::Pong => Json::object([("op", Json::String("pong".to_owned()))]),
    };
    to_compact_json(&json)
}

/// 从单行 JSON 解码 [`ServerMessage`]。
///
/// # Errors
///
/// 当帧超限、JSON 非法或字段缺失时返回错误说明。
pub fn decode_server_message(line: &str) -> Result<ServerMessage, String> {
    if line.len() > MAX_IPC_FRAME {
        return Err("ipc frame exceeds limit".to_owned());
    }
    let json = Json::parse(line).ok_or_else(|| "invalid server json".to_owned())?;
    let op = req_str(&json, "op")?;
    match op {
        "welcome" => {
            let snap = json
                .get("snapshot")
                .ok_or_else(|| "missing snapshot".to_owned())?;
            Ok(ServerMessage::Welcome {
                snapshot: decode_snapshot(snap)?,
            })
        }
        "event" => {
            let ev = json
                .get("event")
                .ok_or_else(|| "missing event".to_owned())?;
            Ok(ServerMessage::Event(decode_event(ev)?))
        }
        "snapshot" => {
            let snap = json
                .get("snapshot")
                .ok_or_else(|| "missing snapshot".to_owned())?;
            Ok(ServerMessage::Snapshot(decode_snapshot(snap)?))
        }
        "error" => Ok(ServerMessage::Error(
            opt_str(&json, "message").unwrap_or_default().to_owned(),
        )),
        "pong" => Ok(ServerMessage::Pong),
        other => Err(format!("unknown server op: {other}")),
    }
}

fn encode_dispatch(rec: &DispatchRecord) -> Json {
    let mut items = vec![
        ("id", jstr(&rec.id)),
        ("repo", jpath(&rec.repo)),
        ("branch", jstr(&rec.branch)),
        ("worktree", jpath(&rec.worktree)),
        ("backend", jstr(rec.backend.key())),
        ("brief", jstr(&rec.brief)),
        ("sessionId", jstr(&rec.session_id)),
        ("status", jstr(rec.status.as_str())),
        ("createdAt", Json::Number(rec.created_at as f64)),
        ("updatedAt", Json::Number(rec.updated_at as f64)),
    ];
    if let Some(base_ref) = &rec.base_ref {
        items.push(("baseRef", jstr(base_ref)));
    }
    if let Some(bot) = &rec.from_bot {
        items.push(("fromBot", jstr(bot)));
    }
    if let Some(model) = &rec.model {
        items.push(("model", jstr(model)));
    }
    if let Some(effort) = &rec.effort {
        items.push(("effort", jstr(effort)));
    }
    if let Some(permissions) = &rec.permissions {
        items.push(("permissions", jstr(permissions)));
    }
    if !rec.fallback_backends.is_empty() {
        items.push((
            "fallbackBackends",
            Json::Array(
                rec.fallback_backends
                    .iter()
                    .map(|b| jstr(b.key()))
                    .collect(),
            ),
        ));
    }
    if let Some(summary) = &rec.summary {
        items.push(("summary", jstr(summary)));
    }
    if let Some(code) = &rec.error_code {
        items.push(("errorCode", jstr(code)));
    }
    if let Some(retry_at) = &rec.retry_at {
        items.push(("retryAt", jstr(retry_at)));
    }
    if let Some(req_b) = rec.requested_backend {
        items.push(("requestedBackend", jstr(req_b.key())));
    }
    if let Some(reason) = &rec.fallback_reason {
        items.push(("fallbackReason", jstr(reason)));
    }
    Json::object(items)
}

fn decode_dispatch(json: &Json) -> Result<DispatchRecord, String> {
    let as_u64 = |k: &str| -> u64 {
        match json.get(k) {
            Some(Json::Number(n)) if *n >= 0.0 => *n as u64,
            _ => 0,
        }
    };
    Ok(DispatchRecord {
        id: req_str(json, "id")?.to_owned(),
        repo: PathBuf::from(req_str(json, "repo")?),
        branch: req_str(json, "branch")?.to_owned(),
        base_ref: opt_str(json, "baseRef").map(str::to_owned),
        worktree: PathBuf::from(req_str(json, "worktree")?),
        backend: backend_from_key(req_str(json, "backend")?),
        brief: req_str(json, "brief")?.to_owned(),
        from_bot: opt_str(json, "fromBot").map(str::to_owned),
        model: opt_str(json, "model").map(str::to_owned),
        effort: opt_str(json, "effort").map(str::to_owned),
        permissions: opt_str(json, "permissions").map(str::to_owned),
        fallback_backends: json
            .get("fallbackBackends")
            .and_then(Json::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Json::as_str)
                    .map(backend_from_key)
                    .collect()
            })
            .unwrap_or_default(),
        session_id: req_str(json, "sessionId")?.to_owned(),
        status: DispatchStatus::from_key(req_str(json, "status")?),
        summary: opt_str(json, "summary").map(str::to_owned),
        error_code: opt_str(json, "errorCode").map(str::to_owned),
        retry_at: opt_str(json, "retryAt").map(str::to_owned),
        requested_backend: opt_str(json, "requestedBackend").map(backend_from_key),
        fallback_reason: opt_str(json, "fallbackReason").map(str::to_owned),
        created_at: as_u64("createdAt"),
        updated_at: as_u64("updatedAt"),
    })
}

fn encode_bot_item(rec: &BotItemRecord) -> Json {
    let mut items = vec![
        ("id", jstr(&rec.id)),
        ("fromBot", jstr(&rec.from_bot)),
        ("toBot", jstr(&rec.to_bot)),
        ("kind", jstr(rec.kind.as_key())),
        ("status", jstr(rec.status.as_key())),
        ("title", jstr(&rec.title)),
        ("note", jstr(&rec.note)),
        ("version", Json::Number(rec.version as f64)),
        ("createdAt", Json::Number(rec.created_at as f64)),
        ("updatedAt", Json::Number(rec.updated_at as f64)),
    ];
    if let Some(wt) = &rec.worktree {
        items.push(("worktree", jpath(wt)));
    }
    if let Some(br) = &rec.branch {
        items.push(("branch", jstr(br)));
    }
    if let Some(verdict) = rec.verdict {
        items.push(("verdict", jstr(verdict.as_key())));
    }
    Json::object(items)
}

fn decode_bot_item(json: &Json) -> Result<BotItemRecord, String> {
    let kind_raw = req_str(json, "kind")?;
    let kind = BotItemKind::from_key(kind_raw)
        .ok_or_else(|| format!("unknown bot item kind: {kind_raw}"))?;
    let status = match opt_str(json, "status") {
        Some(raw) => {
            BotItemStatus::from_key(raw).ok_or_else(|| format!("unknown bot item status: {raw}"))?
        }
        None => BotItemStatus::Open,
    };
    let verdict = match opt_str(json, "verdict") {
        Some(raw) => Some(
            BotItemVerdict::from_key(raw)
                .ok_or_else(|| format!("unknown bot item verdict: {raw}"))?,
        ),
        None => None,
    };
    let as_u64 = |k: &str, default: u64| -> u64 {
        match json.get(k) {
            Some(Json::Number(n)) if *n >= 0.0 => *n as u64,
            _ => default,
        }
    };
    let version = match json.get("version") {
        Some(Json::Number(n)) if n.is_finite() && *n >= 1.0 && n.fract() == 0.0 => *n as u64,
        Some(_) => {
            return Err("invalid bot item version: expected positive integer".to_owned());
        }
        None => 1,
    };
    let created_at = as_u64("createdAt", 0);
    Ok(BotItemRecord {
        id: req_str(json, "id")?.to_owned(),
        from_bot: req_str(json, "fromBot")?.to_owned(),
        to_bot: req_str(json, "toBot")?.to_owned(),
        worktree: opt_str(json, "worktree")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from),
        branch: opt_str(json, "branch")
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        kind,
        status,
        title: opt_str(json, "title").unwrap_or_default().to_owned(),
        verdict,
        note: opt_str(json, "note").unwrap_or_default().to_owned(),
        version,
        created_at,
        updated_at: as_u64("updatedAt", created_at),
    })
}

/// 编码 [`RuntimeSnapshot`]。
#[must_use]
pub fn encode_snapshot(snap: &RuntimeSnapshot) -> Json {
    let persisted = PersistedState {
        version: STATE_SCHEMA_VERSION,
        schedule_runs: snap.schedule_runs.clone(),
        schedule_history: snap.schedule_history.clone(),
        projects: snap.projects.clone(),
        visible_worktrees: snap.visible_worktrees.clone(),
        ui: snap.ui.clone(),
        agent_tabs: snap.agent_tabs.clone(),
        bots: snap.bots.clone(),
        dispatches: snap.dispatches.clone(),
        items: snap.items.clone(),
        sessions: snap.sessions.clone(),
        active_session: snap.active_session.clone(),
        inbox: snap.inbox.clone(),
    };
    let worktrees: Vec<(String, Json)> = snap
        .worktrees
        .iter()
        .map(|(repo, list)| {
            let items = list.iter().map(encode_worktree).collect();
            (repo.to_string_lossy().into_owned(), Json::Array(items))
        })
        .collect();
    let transcripts: Vec<(String, Json)> = snap
        .transcripts
        .iter()
        .map(|(sid, items)| {
            let list = items.iter().map(encode_transcript).collect();
            (sid.clone(), Json::Array(list))
        })
        .collect();
    let mut pairs = vec![
        ("state", encode_state(&persisted)),
        ("worktrees", Json::object(worktrees)),
        ("transcripts", Json::object(transcripts)),
        ("initialized", Json::Bool(snap.initialized)),
    ];
    if let Some(report) = &snap.diff_report {
        pairs.push(("diffReport", encode_diff_report(report)));
    }
    if let Some(file_diff) = &snap.file_diff {
        pairs.push(("fileDiff", encode_file_diff(file_diff)));
    }
    Json::object(pairs)
}

/// 解码 [`RuntimeSnapshot`]。
///
/// # Errors
///
/// 字段类型不匹配或内嵌状态非法时返回错误。
pub fn decode_snapshot(json: &Json) -> Result<RuntimeSnapshot, String> {
    let state_json = json
        .get("state")
        .ok_or_else(|| "missing snapshot state".to_owned())?;
    let persisted = decode_state(state_json)?;
    let mut worktrees = BTreeMap::new();
    if let Some(map) = json.get("worktrees").and_then(Json::as_object) {
        for (repo, list) in map {
            if let Some(items) = list.as_array() {
                let mut parsed = Vec::with_capacity(items.len());
                for item in items {
                    parsed.push(decode_worktree(item)?);
                }
                worktrees.insert(PathBuf::from(repo), parsed);
            }
        }
    }
    let mut transcripts = BTreeMap::new();
    if let Some(map) = json.get("transcripts").and_then(Json::as_object) {
        for (sid, list) in map {
            if let Some(items) = list.as_array() {
                let mut parsed = Vec::with_capacity(items.len());
                for item in items {
                    parsed.push(decode_transcript(item)?);
                }
                transcripts.insert(sid.clone(), parsed);
            }
        }
    }
    let diff_report = match json.get("diffReport") {
        Some(v) => Some(decode_diff_report(v)?),
        None => None,
    };
    let file_diff = match json.get("fileDiff") {
        Some(v) => Some(decode_file_diff(v)?),
        None => None,
    };
    Ok(RuntimeSnapshot {
        schedule_runs: persisted.schedule_runs,
        schedule_history: persisted.schedule_history,
        projects: persisted.projects,
        worktrees,
        visible_worktrees: persisted.visible_worktrees,
        ui: persisted.ui,
        agent_tabs: persisted.agent_tabs,
        bots: persisted.bots,
        dispatches: persisted.dispatches,
        items: persisted.items,
        sessions: persisted.sessions,
        active_session: persisted.active_session,
        inbox: persisted.inbox,
        transcripts,
        diff_report,
        file_diff,
        initialized: json
            .get("initialized")
            .and_then(Json::as_bool)
            .unwrap_or(false),
    })
}

fn encode_command(cmd: &RuntimeCommand) -> Json {
    match cmd {
        RuntimeCommand::RunScheduleNow {
            bot_id,
            schedule_id,
        } => Json::object([
            ("kind", jstr("runScheduleNow")),
            ("botId", jstr(bot_id)),
            ("scheduleId", jstr(schedule_id)),
        ]),
        RuntimeCommand::ToggleScheduleEnabled {
            bot_id,
            schedule_id,
        } => Json::object([
            ("kind", jstr("toggleScheduleEnabled")),
            ("botId", jstr(bot_id)),
            ("scheduleId", jstr(schedule_id)),
        ]),
        RuntimeCommand::DeleteSchedule {
            bot_id,
            schedule_id,
        } => Json::object([
            ("kind", jstr("deleteSchedule")),
            ("botId", jstr(bot_id)),
            ("scheduleId", jstr(schedule_id)),
        ]),
        RuntimeCommand::ReloadSchedules => Json::object([("kind", jstr("reloadSchedules"))]),
        RuntimeCommand::Ping => Json::object([("kind", jstr("ping"))]),
        RuntimeCommand::Shutdown => Json::object([("kind", jstr("shutdown"))]),
        RuntimeCommand::AddProject { root, name } => {
            let mut v = vec![("kind", jstr("addProject")), ("root", jpath(root))];
            if let Some(name) = name {
                v.push(("name", jstr(name)));
            }
            Json::object(v)
        }
        RuntimeCommand::ListWorktrees { repo } => {
            Json::object([("kind", jstr("listWorktrees")), ("repo", jpath(repo))])
        }
        RuntimeCommand::CreateWorktree {
            repo,
            branch,
            base_ref,
            create_branch,
            root_override,
            copy_ignored,
        } => {
            let mut v = vec![
                ("kind", jstr("createWorktree")),
                ("repo", jpath(repo)),
                ("branch", jstr(branch)),
                ("createBranch", Json::Bool(*create_branch)),
                (
                    "copyIgnored",
                    Json::Array(copy_ignored.iter().map(|s| jstr(s)).collect()),
                ),
            ];
            if let Some(b) = base_ref {
                v.push(("baseRef", jstr(b)));
            }
            if let Some(r) = root_override {
                v.push(("rootOverride", jstr(r)));
            }
            Json::object(v)
        }
        RuntimeCommand::CheckWorktree { repo, path } => Json::object([
            ("kind", jstr("checkWorktree")),
            ("repo", jpath(repo)),
            ("path", jpath(path)),
        ]),
        RuntimeCommand::RemoveWorktree { repo, path, force } => Json::object([
            ("kind", jstr("removeWorktree")),
            ("repo", jpath(repo)),
            ("path", jpath(path)),
            ("force", Json::Bool(*force)),
        ]),
        RuntimeCommand::StartSession {
            backend,
            project_root,
            worktree_path,
            title,
        } => {
            let mut v = vec![
                ("kind", jstr("startSession")),
                ("backend", jstr(backend.key())),
                ("projectRoot", jpath(project_root)),
                ("worktreePath", jpath(worktree_path)),
            ];
            if let Some(t) = title {
                v.push(("title", jstr(t)));
            }
            Json::object(v)
        }
        RuntimeCommand::ResumeSession { session_id } => Json::object([
            ("kind", jstr("resumeSession")),
            ("sessionId", jstr(session_id)),
        ]),
        RuntimeCommand::SelectSession { session_id } => {
            let mut v = vec![("kind", jstr("selectSession"))];
            if let Some(id) = session_id {
                v.push(("sessionId", jstr(id)));
            }
            Json::object(v)
        }
        RuntimeCommand::SendPrompt {
            session_id,
            text,
            model,
            effort,
            permissions,
            plan_mode,
        } => {
            let mut v = vec![
                ("kind", jstr("sendPrompt")),
                ("sessionId", jstr(session_id)),
                ("text", jstr(text)),
                ("permissions", jstr(permission_key(*permissions))),
                ("planMode", Json::Bool(*plan_mode)),
            ];
            if let Some(m) = model {
                v.push(("model", jstr(m)));
            }
            if let Some(e) = effort {
                v.push(("effort", jstr(e)));
            }
            Json::object(v)
        }
        RuntimeCommand::StopTurn { session_id } => {
            Json::object([("kind", jstr("stopTurn")), ("sessionId", jstr(session_id))])
        }
        RuntimeCommand::RespondApproval {
            approval_id,
            decision,
        } => Json::object([
            ("kind", jstr("respondApproval")),
            ("approvalId", Json::Number(*approval_id as f64)),
            ("decision", jstr(approval_key(*decision))),
        ]),
        RuntimeCommand::RespondElicitation {
            elicitation_id,
            response,
        } => Json::object([
            ("kind", jstr("respondElicitation")),
            ("elicitationId", Json::Number(*elicitation_id as f64)),
            ("response", encode_elicitation_response(response)),
        ]),
        RuntimeCommand::CloseSession { session_id } => Json::object([
            ("kind", jstr("closeSession")),
            ("sessionId", jstr(session_id)),
        ]),
        RuntimeCommand::MarkInboxRead { id } => {
            Json::object([("kind", jstr("markInboxRead")), ("id", jstr(id))])
        }
        RuntimeCommand::ArchiveInboxItem { id } => {
            Json::object([("kind", jstr("archiveInboxItem")), ("id", jstr(id))])
        }
        RuntimeCommand::LoadDiffFiles { root, base_ref } => {
            let mut v = vec![("kind", jstr("loadDiffFiles")), ("root", jpath(root))];
            if let Some(b) = base_ref {
                v.push(("baseRef", jstr(b)));
            }
            Json::object(v)
        }
        RuntimeCommand::LoadFileDiff {
            root,
            path,
            base_ref,
        } => {
            let mut v = vec![
                ("kind", jstr("loadFileDiff")),
                ("root", jpath(root)),
                ("path", jpath(path)),
            ];
            if let Some(b) = base_ref {
                v.push(("baseRef", jstr(b)));
            }
            Json::object(v)
        }
        RuntimeCommand::SetVisibleWorktrees { repo, paths } => Json::object([
            ("kind", jstr("setVisibleWorktrees")),
            ("repo", jpath(repo)),
            (
                "paths",
                Json::Array(paths.iter().map(|p| jpath(p)).collect()),
            ),
        ]),
        RuntimeCommand::SetProjectBackend { repo, backend } => {
            let mut items = vec![("kind", jstr("setProjectBackend")), ("repo", jpath(repo))];
            if let Some(b) = backend {
                items.push(("backend", jstr(b.key())));
            }
            Json::object(items)
        }
        RuntimeCommand::SaveUiPreferences(ui) => {
            let state = PersistedState {
                ui: ui.clone(),
                ..PersistedState::default()
            };
            Json::object([
                ("kind", jstr("saveUiPreferences")),
                ("state", encode_state(&state)),
            ])
        }
        RuntimeCommand::SaveAgentTabs(tabs) => {
            let state = PersistedState {
                agent_tabs: tabs.clone(),
                ..PersistedState::default()
            };
            Json::object([
                ("kind", jstr("saveAgentTabs")),
                ("state", encode_state(&state)),
            ])
        }
        RuntimeCommand::SaveBots(bots) => {
            let state = PersistedState {
                bots: bots.clone(),
                ..PersistedState::default()
            };
            Json::object([("kind", jstr("saveBots")), ("state", encode_state(&state))])
        }
        RuntimeCommand::CreateBot(req) => {
            let mut items = vec![
                ("kind", jstr("createBot")),
                ("name", jstr(&req.name)),
                ("backend", jstr(req.backend.key())),
                ("systemPrompt", jstr(&req.system_prompt)),
                ("memoryEnabled", Json::Bool(req.memory_enabled)),
            ];
            if let Some(dir) = &req.workspace_dir {
                items.push(("workspaceDir", jpath(dir)));
            }
            if let Some(avatar) = &req.avatar {
                items.push(("avatar", jstr(avatar)));
            }
            if let Some(color) = req.color {
                items.push(("color", Json::Number(f64::from(color))));
            }
            Json::object(items)
        }
        RuntimeCommand::UpdateBot(req) => {
            let mut items = vec![("kind", jstr("updateBot")), ("id", jstr(&req.id))];
            if let Some(name) = &req.name {
                items.push(("name", jstr(name)));
            }
            if let Some(backend) = req.backend {
                items.push(("backend", jstr(backend.key())));
            }
            if let Some(dir_opt) = &req.workspace_dir {
                items.push((
                    "workspaceDir",
                    dir_opt.as_ref().map_or(Json::Null, |p| jpath(p)),
                ));
            }
            if let Some(prompt) = &req.system_prompt {
                items.push(("systemPrompt", jstr(prompt)));
            }
            if let Some(avatar_opt) = &req.avatar {
                items.push((
                    "avatar",
                    avatar_opt.as_ref().map_or(Json::Null, |a| jstr(a)),
                ));
            }
            if let Some(color_opt) = req.color {
                items.push((
                    "color",
                    color_opt.map_or(Json::Null, |c| Json::Number(f64::from(c))),
                ));
            }
            if let Some(mem) = req.memory_enabled {
                items.push(("memoryEnabled", Json::Bool(mem)));
            }
            Json::object(items)
        }
        RuntimeCommand::DispatchTask(req) => {
            let mut items = vec![
                ("kind", jstr("dispatchTask")),
                ("repo", jpath(&req.repo)),
                ("branch", jstr(&req.branch)),
                ("brief", jstr(&req.brief)),
            ];
            if let Some(backend) = req.backend {
                items.push(("backend", jstr(backend.key())));
            }
            if let Some(base_ref) = &req.base_ref {
                items.push(("baseRef", jstr(base_ref)));
            }
            if let Some(bot) = &req.from_bot {
                items.push(("fromBot", jstr(bot)));
            }
            if let Some(wt) = &req.worktree_path {
                items.push(("worktreePath", jpath(wt)));
            }
            if let Some(model) = &req.model {
                items.push(("model", jstr(model)));
            }
            if let Some(effort) = &req.effort {
                items.push(("effort", jstr(effort)));
            }
            if let Some(permissions) = &req.permissions {
                items.push(("permissions", jstr(permissions)));
            }
            if !req.fallback_backends.is_empty() {
                items.push((
                    "fallbackBackends",
                    Json::Array(
                        req.fallback_backends
                            .iter()
                            .map(|b| jstr(b.key()))
                            .collect(),
                    ),
                ));
            }
            Json::object(items)
        }
        RuntimeCommand::UpdateDispatchStatus {
            dispatch_id,
            status,
            summary,
            provider_session_id,
            error_code,
            retry_at,
        } => {
            let mut items = vec![
                ("kind", jstr("updateDispatchStatus")),
                ("dispatchId", jstr(dispatch_id)),
                ("status", jstr(status.as_str())),
            ];
            if let Some(s) = summary {
                items.push(("summary", jstr(s)));
            }
            if let Some(p) = provider_session_id {
                items.push(("providerSessionId", jstr(p)));
            }
            if let Some(code) = error_code {
                items.push(("errorCode", jstr(code)));
            }
            if let Some(r) = retry_at {
                items.push(("retryAt", jstr(r)));
            }
            Json::object(items)
        }
        RuntimeCommand::ReportAgentQuotas(quotas) => {
            let items = quotas
                .iter()
                .map(|q| {
                    let buckets = q
                        .buckets
                        .iter()
                        .map(|b| {
                            let mut obj = vec![
                                ("group", jstr(&b.group)),
                                ("label", jstr(&b.label)),
                                ("windowMinutes", Json::Number(b.window_minutes as f64)),
                                ("remainingPct", Json::Number(b.remaining_pct)),
                            ];
                            if let Some(ts) = b.resets_at {
                                obj.push(("resetsAt", Json::Number(ts as f64)));
                            }
                            if let Some(note) = &b.note {
                                obj.push(("note", jstr(note)));
                            }
                            Json::object(obj)
                        })
                        .collect();
                    let mut obj = vec![
                        ("backend", jstr(q.backend.key())),
                        ("buckets", Json::Array(buckets)),
                        ("updatedAt", Json::Number(q.updated_at as f64)),
                    ];
                    if let Some(tier) = &q.tier {
                        obj.push(("tier", jstr(tier)));
                    }
                    if let Some(err) = &q.error {
                        obj.push(("error", jstr(err)));
                    }
                    Json::object(obj)
                })
                .collect();
            Json::object([
                ("kind", jstr("reportAgentQuotas")),
                ("quotas", Json::Array(items)),
            ])
        }
        RuntimeCommand::CreateBotItem(req) => {
            let mut items = vec![
                ("kind", jstr("createBotItem")),
                ("fromBot", jstr(&req.from_bot)),
                ("toBot", jstr(&req.to_bot)),
                ("itemKind", jstr(req.kind.as_key())),
                ("title", jstr(&req.title)),
                ("note", jstr(&req.note)),
            ];
            if let Some(wt) = &req.worktree {
                items.push(("worktree", jpath(wt)));
            }
            if let Some(br) = &req.branch {
                items.push(("branch", jstr(br)));
            }
            Json::object(items)
        }
        RuntimeCommand::ReassignBotItem {
            id,
            to_bot,
            note,
            expected_version,
        } => {
            let mut items = vec![
                ("kind", jstr("reassignBotItem")),
                ("id", jstr(id)),
                ("toBot", jstr(to_bot)),
                ("expectedVersion", Json::Number(*expected_version as f64)),
            ];
            if let Some(note) = note {
                items.push(("note", jstr(note)));
            }
            Json::object(items)
        }
        RuntimeCommand::CompleteBotItem {
            id,
            verdict,
            note,
            expected_version,
        } => {
            let mut items = vec![
                ("kind", jstr("completeBotItem")),
                ("id", jstr(id)),
                ("note", jstr(note)),
                ("expectedVersion", Json::Number(*expected_version as f64)),
            ];
            if let Some(verdict) = verdict {
                items.push(("verdict", jstr(verdict.as_key())));
            }
            Json::object(items)
        }
    }
}

fn decode_command(json: &Json) -> Result<RuntimeCommand, String> {
    match req_str(json, "kind")? {
        "runScheduleNow" => Ok(RuntimeCommand::RunScheduleNow {
            bot_id: req_str(json, "botId")?.to_owned(),
            schedule_id: req_str(json, "scheduleId")?.to_owned(),
        }),
        "toggleScheduleEnabled" => Ok(RuntimeCommand::ToggleScheduleEnabled {
            bot_id: req_str(json, "botId")?.to_owned(),
            schedule_id: req_str(json, "scheduleId")?.to_owned(),
        }),
        "deleteSchedule" => Ok(RuntimeCommand::DeleteSchedule {
            bot_id: req_str(json, "botId")?.to_owned(),
            schedule_id: req_str(json, "scheduleId")?.to_owned(),
        }),
        "reloadSchedules" => Ok(RuntimeCommand::ReloadSchedules),
        "ping" => Ok(RuntimeCommand::Ping),
        "shutdown" => Ok(RuntimeCommand::Shutdown),
        "addProject" => Ok(RuntimeCommand::AddProject {
            root: PathBuf::from(req_str(json, "root")?),
            name: opt_str(json, "name").map(str::to_owned),
        }),
        "listWorktrees" => Ok(RuntimeCommand::ListWorktrees {
            repo: PathBuf::from(req_str(json, "repo")?),
        }),
        "createWorktree" => Ok(RuntimeCommand::CreateWorktree {
            repo: PathBuf::from(req_str(json, "repo")?),
            branch: req_str(json, "branch")?.to_owned(),
            base_ref: opt_str(json, "baseRef").map(str::to_owned),
            create_branch: json
                .get("createBranch")
                .and_then(Json::as_bool)
                .unwrap_or(true),
            root_override: opt_str(json, "rootOverride").map(str::to_owned),
            copy_ignored: json
                .get("copyIgnored")
                .and_then(Json::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Json::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        }),
        "checkWorktree" => Ok(RuntimeCommand::CheckWorktree {
            repo: PathBuf::from(req_str(json, "repo")?),
            path: PathBuf::from(req_str(json, "path")?),
        }),
        "removeWorktree" => Ok(RuntimeCommand::RemoveWorktree {
            repo: PathBuf::from(req_str(json, "repo")?),
            path: PathBuf::from(req_str(json, "path")?),
            force: json.get("force").and_then(Json::as_bool).unwrap_or(false),
        }),
        "startSession" => Ok(RuntimeCommand::StartSession {
            backend: backend_from_key(req_str(json, "backend")?),
            project_root: PathBuf::from(req_str(json, "projectRoot")?),
            worktree_path: PathBuf::from(req_str(json, "worktreePath")?),
            title: opt_str(json, "title").map(str::to_owned),
        }),
        "resumeSession" => Ok(RuntimeCommand::ResumeSession {
            session_id: req_str(json, "sessionId")?.to_owned(),
        }),
        "selectSession" => Ok(RuntimeCommand::SelectSession {
            session_id: opt_str(json, "sessionId").map(str::to_owned),
        }),
        "sendPrompt" => Ok(RuntimeCommand::SendPrompt {
            session_id: req_str(json, "sessionId")?.to_owned(),
            text: req_str(json, "text")?.to_owned(),
            model: opt_str(json, "model").map(str::to_owned),
            effort: opt_str(json, "effort").map(str::to_owned),
            permissions: parse_permission(opt_str(json, "permissions").unwrap_or("ask")),
            plan_mode: json
                .get("planMode")
                .and_then(Json::as_bool)
                .unwrap_or(false),
        }),
        "stopTurn" => Ok(RuntimeCommand::StopTurn {
            session_id: req_str(json, "sessionId")?.to_owned(),
        }),
        "respondApproval" => Ok(RuntimeCommand::RespondApproval {
            approval_id: req_u64(json, "approvalId")?,
            decision: parse_approval(req_str(json, "decision")?),
        }),
        "respondElicitation" => Ok(RuntimeCommand::RespondElicitation {
            elicitation_id: req_u64(json, "elicitationId")?,
            response: decode_elicitation_response(
                json.get("response")
                    .ok_or_else(|| "missing response".to_owned())?,
            )?,
        }),
        "closeSession" => Ok(RuntimeCommand::CloseSession {
            session_id: req_str(json, "sessionId")?.to_owned(),
        }),
        "markInboxRead" => Ok(RuntimeCommand::MarkInboxRead {
            id: req_str(json, "id")?.to_owned(),
        }),
        "archiveInboxItem" => Ok(RuntimeCommand::ArchiveInboxItem {
            id: req_str(json, "id")?.to_owned(),
        }),
        "loadDiffFiles" => Ok(RuntimeCommand::LoadDiffFiles {
            root: PathBuf::from(req_str(json, "root")?),
            base_ref: opt_str(json, "baseRef").map(str::to_owned),
        }),
        "loadFileDiff" => Ok(RuntimeCommand::LoadFileDiff {
            root: PathBuf::from(req_str(json, "root")?),
            path: PathBuf::from(req_str(json, "path")?),
            base_ref: opt_str(json, "baseRef").map(str::to_owned),
        }),
        "setVisibleWorktrees" => Ok(RuntimeCommand::SetVisibleWorktrees {
            repo: PathBuf::from(req_str(json, "repo")?),
            paths: json
                .get("paths")
                .and_then(Json::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Json::as_str)
                        .map(PathBuf::from)
                        .collect()
                })
                .unwrap_or_default(),
        }),
        "setProjectBackend" => Ok(RuntimeCommand::SetProjectBackend {
            repo: PathBuf::from(req_str(json, "repo")?),
            backend: opt_str(json, "backend").map(backend_from_key),
        }),
        "saveUiPreferences" => {
            let state = decode_state(
                json.get("state")
                    .ok_or_else(|| "missing state".to_owned())?,
            )?;
            Ok(RuntimeCommand::SaveUiPreferences(state.ui))
        }
        "saveAgentTabs" => {
            let state = decode_state(
                json.get("state")
                    .ok_or_else(|| "missing state".to_owned())?,
            )?;
            Ok(RuntimeCommand::SaveAgentTabs(state.agent_tabs))
        }
        "saveBots" => {
            let state = decode_state(
                json.get("state")
                    .ok_or_else(|| "missing state".to_owned())?,
            )?;
            Ok(RuntimeCommand::SaveBots(state.bots))
        }
        "createBot" => Ok(RuntimeCommand::CreateBot(crate::types::BotCreateRequest {
            name: req_str(json, "name")?.to_owned(),
            backend: backend_from_key(req_str(json, "backend")?),
            workspace_dir: opt_str(json, "workspaceDir").map(PathBuf::from),
            system_prompt: opt_str(json, "systemPrompt").unwrap_or("").to_owned(),
            avatar: opt_str(json, "avatar").map(str::to_owned),
            color: json
                .get("color")
                .and_then(|v| match v {
                    Json::Number(n) => Some(*n),
                    _ => None,
                })
                .and_then(|v| (0.0..=255.0).contains(&v).then_some(v as u8)),
            memory_enabled: json
                .get("memoryEnabled")
                .and_then(Json::as_bool)
                .unwrap_or(true),
        })),
        "updateBot" => {
            let workspace_dir = match json.get("workspaceDir") {
                None => None,
                Some(Json::Null) => Some(None),
                Some(v) => {
                    Some(Some(PathBuf::from(v.as_str().ok_or_else(|| {
                        "workspaceDir must be string or null".to_owned()
                    })?)))
                }
            };
            let avatar = match json.get("avatar") {
                None => None,
                Some(Json::Null) => Some(None),
                Some(v) => Some(Some(
                    v.as_str()
                        .ok_or_else(|| "avatar must be string or null".to_owned())?
                        .to_owned(),
                )),
            };
            let color = match json.get("color") {
                None => None,
                Some(Json::Null) => Some(None),
                Some(v) => {
                    let n = match v {
                        Json::Number(n) => *n,
                        _ => return Err("color must be integer or null".to_owned()),
                    };
                    if !(0.0..=255.0).contains(&n) || n.fract() != 0.0 {
                        return Err(format!("invalid color value: {n}"));
                    }
                    Some(Some(n as u8))
                }
            };
            Ok(RuntimeCommand::UpdateBot(crate::types::BotUpdateRequest {
                id: req_str(json, "id")?.to_owned(),
                name: opt_str(json, "name").map(str::to_owned),
                backend: opt_str(json, "backend").map(backend_from_key),
                workspace_dir,
                system_prompt: opt_str(json, "systemPrompt").map(str::to_owned),
                avatar,
                color,
                memory_enabled: json.get("memoryEnabled").and_then(Json::as_bool),
            }))
        }
        "dispatchTask" => Ok(RuntimeCommand::DispatchTask(DispatchRequest {
            repo: PathBuf::from(req_str(json, "repo")?),
            branch: req_str(json, "branch")?.to_owned(),
            base_ref: opt_str(json, "baseRef").map(str::to_owned),
            backend: opt_str(json, "backend").map(backend_from_key),
            brief: req_str(json, "brief")?.to_owned(),
            from_bot: opt_str(json, "fromBot").map(str::to_owned),
            worktree_path: opt_str(json, "worktreePath").map(PathBuf::from),
            model: opt_str(json, "model").map(str::to_owned),
            effort: opt_str(json, "effort").map(str::to_owned),
            permissions: opt_str(json, "permissions").map(str::to_owned),
            fallback_backends: json
                .get("fallbackBackends")
                .and_then(Json::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Json::as_str)
                        .map(backend_from_key)
                        .collect()
                })
                .unwrap_or_default(),
        })),
        "updateDispatchStatus" => Ok(RuntimeCommand::UpdateDispatchStatus {
            dispatch_id: req_str(json, "dispatchId")?.to_owned(),
            status: DispatchStatus::from_key(req_str(json, "status")?),
            summary: opt_str(json, "summary").map(str::to_owned),
            provider_session_id: opt_str(json, "providerSessionId").map(str::to_owned),
            error_code: opt_str(json, "errorCode").map(str::to_owned),
            retry_at: opt_str(json, "retryAt").map(str::to_owned),
        }),
        "reportAgentQuotas" => {
            let quotas = json
                .get("quotas")
                .and_then(Json::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|q| {
                            let backend = backend_from_key(q.get("backend")?.as_str()?);
                            let buckets = q
                                .get("buckets")
                                .and_then(Json::as_array)
                                .map(|bs| {
                                    bs.iter()
                                        .filter_map(|b| {
                                            let remaining_pct = match b.get("remainingPct") {
                                                Some(Json::Number(n)) => *n,
                                                _ => return None,
                                            };
                                            let window_minutes = match b.get("windowMinutes") {
                                                Some(Json::Number(n)) if *n >= 0.0 => *n as u64,
                                                _ => 0,
                                            };
                                            let resets_at = match b.get("resetsAt") {
                                                Some(Json::Number(n)) if *n >= 0.0 => {
                                                    Some(*n as u64)
                                                }
                                                _ => None,
                                            };
                                            Some(crate::quota::QuotaBucket {
                                                group: opt_str(b, "group").unwrap_or("").to_owned(),
                                                label: opt_str(b, "label").unwrap_or("").to_owned(),
                                                window_minutes,
                                                remaining_pct,
                                                resets_at,
                                                note: opt_str(b, "note").map(str::to_owned),
                                            })
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            let updated_at = match q.get("updatedAt") {
                                Some(Json::Number(n)) if *n >= 0.0 => *n as u64,
                                _ => 0,
                            };
                            Some(crate::quota::AgentQuotaSnapshot {
                                backend,
                                tier: opt_str(q, "tier").map(str::to_owned),
                                buckets,
                                updated_at,
                                error: opt_str(q, "error").map(str::to_owned),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Ok(RuntimeCommand::ReportAgentQuotas(quotas))
        }
        "createBotItem" => {
            let item_kind_raw = req_str(json, "itemKind")?;
            let kind = BotItemKind::from_key(item_kind_raw)
                .ok_or_else(|| format!("unknown bot item kind: {item_kind_raw}"))?;
            Ok(RuntimeCommand::CreateBotItem(BotItemRequest {
                from_bot: req_str(json, "fromBot")?.to_owned(),
                to_bot: req_str(json, "toBot")?.to_owned(),
                worktree: opt_str(json, "worktree").map(PathBuf::from),
                branch: opt_str(json, "branch").map(str::to_owned),
                kind,
                title: req_str(json, "title")?.to_owned(),
                note: opt_str(json, "note").unwrap_or_default().to_owned(),
            }))
        }
        "reassignBotItem" => Ok(RuntimeCommand::ReassignBotItem {
            id: req_str(json, "id")?.to_owned(),
            to_bot: req_str(json, "toBot")?.to_owned(),
            note: opt_str(json, "note").map(str::to_owned),
            expected_version: req_u64(json, "expectedVersion")?,
        }),
        "completeBotItem" => {
            let verdict = match opt_str(json, "verdict") {
                Some(raw) => Some(
                    BotItemVerdict::from_key(raw)
                        .ok_or_else(|| format!("unknown bot item verdict: {raw}"))?,
                ),
                None => None,
            };
            Ok(RuntimeCommand::CompleteBotItem {
                id: req_str(json, "id")?.to_owned(),
                verdict,
                note: opt_str(json, "note").unwrap_or_default().to_owned(),
                expected_version: req_u64(json, "expectedVersion")?,
            })
        }
        other => Err(format!("unknown command kind: {other}")),
    }
}

fn encode_event(ev: &RuntimeEvent) -> Json {
    match ev {
        RuntimeEvent::ScheduleRunUpdated(run) => Json::object([
            ("kind", jstr("scheduleRunUpdated")),
            ("run", crate::store::encode_schedule_run(run)),
        ]),
        RuntimeEvent::SchedulesChanged => Json::object([("kind", jstr("schedulesChanged"))]),
        RuntimeEvent::StateChanged => Json::object([("kind", jstr("stateChanged"))]),
        RuntimeEvent::Pong => Json::object([("kind", jstr("pong"))]),
        RuntimeEvent::WorktreesUpdated { repo, worktrees } => Json::object([
            ("kind", jstr("worktreesUpdated")),
            ("repo", jpath(repo)),
            (
                "worktrees",
                Json::Array(worktrees.iter().map(encode_worktree).collect()),
            ),
        ]),
        RuntimeEvent::WorktreeChecked {
            repo,
            path,
            summary,
        } => Json::object([
            ("kind", jstr("worktreeChecked")),
            ("repo", jpath(repo)),
            ("path", jpath(path)),
            ("summary", encode_worktree_check(summary)),
        ]),
        RuntimeEvent::DiffReportUpdated(report) => Json::object([
            ("kind", jstr("diffReportUpdated")),
            ("report", encode_diff_report(report)),
        ]),
        RuntimeEvent::FileDiffUpdated(diff) => Json::object([
            ("kind", jstr("fileDiffUpdated")),
            ("diff", encode_file_diff(diff)),
        ]),
        RuntimeEvent::TaskDispatched(rec) => Json::object([
            ("kind", jstr("taskDispatched")),
            ("dispatch", encode_dispatch(rec)),
        ]),
        RuntimeEvent::DispatchUpdated(rec) => Json::object([
            ("kind", jstr("dispatchUpdated")),
            ("dispatch", encode_dispatch(rec)),
        ]),
        RuntimeEvent::BotItemUpdated(rec) => Json::object([
            ("kind", jstr("botItemUpdated")),
            ("item", encode_bot_item(rec)),
        ]),
        RuntimeEvent::BotUpdated(rec) => {
            let state = PersistedState {
                bots: vec![rec.clone()],
                ..PersistedState::default()
            };
            Json::object([
                ("kind", jstr("botUpdated")),
                ("state", encode_state(&state)),
            ])
        }
        RuntimeEvent::Error(err) => {
            Json::object([("kind", jstr("error")), ("error", encode_error(err))])
        }
    }
}

fn decode_event(json: &Json) -> Result<RuntimeEvent, String> {
    match req_str(json, "kind")? {
        "scheduleRunUpdated" => Ok(RuntimeEvent::ScheduleRunUpdated(
            crate::store::decode_schedule_run(json.get("run").ok_or("missing run")?)?,
        )),
        "schedulesChanged" => Ok(RuntimeEvent::SchedulesChanged),
        "stateChanged" => Ok(RuntimeEvent::StateChanged),
        "pong" => Ok(RuntimeEvent::Pong),
        "worktreesUpdated" => {
            let mut worktrees = Vec::new();
            if let Some(arr) = json.get("worktrees").and_then(Json::as_array) {
                for item in arr {
                    worktrees.push(decode_worktree(item)?);
                }
            }
            Ok(RuntimeEvent::WorktreesUpdated {
                repo: PathBuf::from(req_str(json, "repo")?),
                worktrees,
            })
        }
        "worktreeChecked" => Ok(RuntimeEvent::WorktreeChecked {
            repo: PathBuf::from(req_str(json, "repo")?),
            path: PathBuf::from(req_str(json, "path")?),
            summary: decode_worktree_check(
                json.get("summary")
                    .ok_or_else(|| "missing summary".to_owned())?,
            )?,
        }),
        "diffReportUpdated" => Ok(RuntimeEvent::DiffReportUpdated(decode_diff_report(
            json.get("report")
                .ok_or_else(|| "missing report".to_owned())?,
        )?)),
        "fileDiffUpdated" => Ok(RuntimeEvent::FileDiffUpdated(decode_file_diff(
            json.get("diff").ok_or_else(|| "missing diff".to_owned())?,
        )?)),
        "taskDispatched" => Ok(RuntimeEvent::TaskDispatched(decode_dispatch(
            json.get("dispatch")
                .ok_or_else(|| "missing dispatch".to_owned())?,
        )?)),
        "dispatchUpdated" => Ok(RuntimeEvent::DispatchUpdated(decode_dispatch(
            json.get("dispatch")
                .ok_or_else(|| "missing dispatch".to_owned())?,
        )?)),
        "botItemUpdated" => Ok(RuntimeEvent::BotItemUpdated(decode_bot_item(
            json.get("item").ok_or_else(|| "missing item".to_owned())?,
        )?)),
        "botUpdated" => {
            let mut state = decode_state(
                json.get("state")
                    .ok_or_else(|| "missing state".to_owned())?,
            )?;
            let bot = state
                .bots
                .pop()
                .ok_or_else(|| "missing bot in botUpdated".to_owned())?;
            Ok(RuntimeEvent::BotUpdated(bot))
        }
        "error" => Ok(RuntimeEvent::Error(decode_error(
            json.get("error")
                .ok_or_else(|| "missing error".to_owned())?,
        )?)),
        other => Err(format!("unknown event kind: {other}")),
    }
}

fn encode_error(err: &RuntimeError) -> Json {
    match err {
        RuntimeError::Disconnected => Json::object([("kind", jstr("disconnected"))]),
        RuntimeError::SessionNotFound(id) => {
            Json::object([("kind", jstr("sessionNotFound")), ("id", jstr(id))])
        }
        RuntimeError::ProjectNotFound(p) => {
            Json::object([("kind", jstr("projectNotFound")), ("path", jpath(p))])
        }
        RuntimeError::ApprovalNotFound(id) => Json::object([
            ("kind", jstr("approvalNotFound")),
            ("id", Json::Number(*id as f64)),
        ]),
        RuntimeError::ElicitationNotFound(id) => Json::object([
            ("kind", jstr("elicitationNotFound")),
            ("id", Json::Number(*id as f64)),
        ]),
        RuntimeError::Provider(msg) => {
            Json::object([("kind", jstr("provider")), ("message", jstr(msg))])
        }
        RuntimeError::Git(msg) => Json::object([("kind", jstr("git")), ("message", jstr(msg))]),
        RuntimeError::Persistence(msg) => {
            Json::object([("kind", jstr("persistence")), ("message", jstr(msg))])
        }
        RuntimeError::InvalidArgument(msg) => {
            Json::object([("kind", jstr("invalidArgument")), ("message", jstr(msg))])
        }
    }
}

fn decode_error(json: &Json) -> Result<RuntimeError, String> {
    match req_str(json, "kind")? {
        "disconnected" => Ok(RuntimeError::Disconnected),
        "sessionNotFound" => Ok(RuntimeError::SessionNotFound(
            req_str(json, "id")?.to_owned(),
        )),
        "projectNotFound" => Ok(RuntimeError::ProjectNotFound(PathBuf::from(req_str(
            json, "path",
        )?))),
        "approvalNotFound" => Ok(RuntimeError::ApprovalNotFound(req_u64(json, "id")?)),
        "elicitationNotFound" => Ok(RuntimeError::ElicitationNotFound(req_u64(json, "id")?)),
        "provider" => Ok(RuntimeError::Provider(
            opt_str(json, "message").unwrap_or_default().to_owned(),
        )),
        "git" => Ok(RuntimeError::Git(
            opt_str(json, "message").unwrap_or_default().to_owned(),
        )),
        "persistence" => Ok(RuntimeError::Persistence(
            opt_str(json, "message").unwrap_or_default().to_owned(),
        )),
        "invalidArgument" => Ok(RuntimeError::InvalidArgument(
            opt_str(json, "message").unwrap_or_default().to_owned(),
        )),
        other => Err(format!("unknown error kind: {other}")),
    }
}

fn encode_worktree(w: &WorktreeRecord) -> Json {
    let mut v = vec![
        ("path", jpath(&w.path)),
        ("locked", Json::Bool(w.locked)),
        ("prunable", Json::Bool(w.prunable)),
    ];
    if let Some(b) = &w.branch {
        v.push(("branch", jstr(b)));
    }
    if let Some(o) = &w.oid {
        v.push(("oid", jstr(o)));
    }
    Json::object(v)
}

fn decode_worktree(json: &Json) -> Result<WorktreeRecord, String> {
    Ok(WorktreeRecord {
        path: PathBuf::from(req_str(json, "path")?),
        branch: opt_str(json, "branch").map(str::to_owned),
        oid: opt_str(json, "oid").map(str::to_owned),
        locked: json.get("locked").and_then(Json::as_bool).unwrap_or(false),
        prunable: json
            .get("prunable")
            .and_then(Json::as_bool)
            .unwrap_or(false),
    })
}

fn encode_worktree_check(s: &WorktreeCheckSummary) -> Json {
    Json::object([
        ("changed", Json::Number(s.changed as f64)),
        ("untracked", Json::Number(s.untracked as f64)),
        ("merged", Json::Bool(s.merged)),
        ("unreachable", Json::Number(s.unreachable as f64)),
    ])
}

fn decode_worktree_check(json: &Json) -> Result<WorktreeCheckSummary, String> {
    Ok(WorktreeCheckSummary {
        changed: req_u64(json, "changed")? as usize,
        untracked: req_u64(json, "untracked")? as usize,
        merged: json.get("merged").and_then(Json::as_bool).unwrap_or(false),
        unreachable: req_u64(json, "unreachable")? as usize,
    })
}

fn encode_transcript(t: &TranscriptEntry) -> Json {
    let kind = match t.kind {
        TranscriptKind::User => "user",
        TranscriptKind::Message => "message",
        TranscriptKind::Commentary => "commentary",
        TranscriptKind::Command => "command",
        TranscriptKind::FileChange => "fileChange",
        TranscriptKind::Tool => "tool",
        TranscriptKind::Error => "error",
    };
    Json::object([
        ("id", jstr(&t.id)),
        ("kind", jstr(kind)),
        ("text", jstr(&t.text)),
        ("output", jstr(&t.output)),
        ("done", Json::Bool(t.done)),
        (
            "files",
            Json::Array(t.files.iter().map(|s| jstr(s)).collect()),
        ),
    ])
}

fn decode_transcript(json: &Json) -> Result<TranscriptEntry, String> {
    let kind = match req_str(json, "kind")? {
        "user" => TranscriptKind::User,
        "message" => TranscriptKind::Message,
        "commentary" => TranscriptKind::Commentary,
        "command" => TranscriptKind::Command,
        "fileChange" => TranscriptKind::FileChange,
        "tool" => TranscriptKind::Tool,
        _ => TranscriptKind::Error,
    };
    Ok(TranscriptEntry {
        id: req_str(json, "id")?.to_owned(),
        kind,
        text: opt_str(json, "text").unwrap_or_default().to_owned(),
        output: opt_str(json, "output").unwrap_or_default().to_owned(),
        done: json.get("done").and_then(Json::as_bool).unwrap_or(false),
        files: json
            .get("files")
            .and_then(Json::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Json::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
    })
}

fn encode_diff_report(r: &DiffReport) -> Json {
    let files = r
        .files
        .iter()
        .map(|f| {
            let change = match f.change {
                DiffChange::Added => "added",
                DiffChange::Modified => "modified",
                DiffChange::Deleted => "deleted",
                DiffChange::Renamed => "renamed",
                DiffChange::Untracked => "untracked",
                DiffChange::Conflicted => "conflicted",
            };
            let mut v = vec![
                ("path", jstr(&f.path)),
                ("fullPath", jpath(&f.full_path)),
                ("change", jstr(change)),
            ];
            if let Some(from) = &f.from {
                v.push(("from", jstr(from)));
            }
            if let Some(a) = f.added {
                v.push(("added", Json::Number(a as f64)));
            }
            if let Some(rm) = f.removed {
                v.push(("removed", Json::Number(rm as f64)));
            }
            Json::object(v)
        })
        .collect();
    Json::object([
        ("root", jpath(&r.root)),
        ("baseRef", jstr(&r.base_ref)),
        ("files", Json::Array(files)),
    ])
}

fn decode_diff_report(json: &Json) -> Result<DiffReport, String> {
    let mut files = Vec::new();
    if let Some(arr) = json.get("files").and_then(Json::as_array) {
        for f in arr {
            let change = match opt_str(f, "change").unwrap_or("modified") {
                "added" => DiffChange::Added,
                "deleted" => DiffChange::Deleted,
                "renamed" => DiffChange::Renamed,
                "untracked" => DiffChange::Untracked,
                "conflicted" => DiffChange::Conflicted,
                _ => DiffChange::Modified,
            };
            files.push(DiffFileSummary {
                path: req_str(f, "path")?.to_owned(),
                full_path: PathBuf::from(req_str(f, "fullPath")?),
                from: opt_str(f, "from").map(str::to_owned),
                change,
                added: f.get("added").and_then(Json::as_number).map(|n| n as usize),
                removed: f
                    .get("removed")
                    .and_then(Json::as_number)
                    .map(|n| n as usize),
            });
        }
    }
    Ok(DiffReport {
        root: PathBuf::from(req_str(json, "root")?),
        base_ref: opt_str(json, "baseRef").unwrap_or("HEAD").to_owned(),
        files,
    })
}

fn encode_file_diff(d: &FileDiff) -> Json {
    Json::object([
        ("root", jpath(&d.root)),
        ("baseRef", jstr(&d.base_ref)),
        ("path", jpath(&d.path)),
        ("patch", jstr(&d.patch)),
        ("truncated", Json::Bool(d.truncated)),
    ])
}

fn decode_file_diff(json: &Json) -> Result<FileDiff, String> {
    Ok(FileDiff {
        root: PathBuf::from(req_str(json, "root")?),
        base_ref: opt_str(json, "baseRef").unwrap_or("HEAD").to_owned(),
        path: PathBuf::from(req_str(json, "path")?),
        patch: opt_str(json, "patch").unwrap_or_default().to_owned(),
        truncated: json
            .get("truncated")
            .and_then(Json::as_bool)
            .unwrap_or(false),
    })
}

fn encode_elicitation_response(resp: &ElicitationResponse) -> Json {
    match resp {
        ElicitationResponse::Decline => Json::object([("kind", jstr("decline"))]),
        ElicitationResponse::Cancel => Json::object([("kind", jstr("cancel"))]),
        ElicitationResponse::Accept(pairs) => {
            let entries = pairs
                .iter()
                .map(|(k, v)| {
                    let val = match v {
                        ElicitationValue::String(s) => {
                            Json::object([("t", jstr("s")), ("v", jstr(s))])
                        }
                        ElicitationValue::Strings(list) => Json::object([
                            ("t", jstr("ss")),
                            ("v", Json::Array(list.iter().map(|s| jstr(s)).collect())),
                        ]),
                        ElicitationValue::Bool(b) => {
                            Json::object([("t", jstr("b")), ("v", Json::Bool(*b))])
                        }
                        ElicitationValue::Integer(i) => {
                            Json::object([("t", jstr("i")), ("v", Json::Number(*i as f64))])
                        }
                        ElicitationValue::Number(n) => {
                            Json::object([("t", jstr("n")), ("v", Json::Number(*n))])
                        }
                    };
                    Json::object([("k", jstr(k)), ("val", val)])
                })
                .collect();
            Json::object([("kind", jstr("accept")), ("values", Json::Array(entries))])
        }
    }
}

fn decode_elicitation_response(json: &Json) -> Result<ElicitationResponse, String> {
    match req_str(json, "kind")? {
        "decline" => Ok(ElicitationResponse::Decline),
        "cancel" => Ok(ElicitationResponse::Cancel),
        "accept" => {
            let mut pairs = Vec::new();
            if let Some(arr) = json.get("values").and_then(Json::as_array) {
                for entry in arr {
                    let key = req_str(entry, "k")?.to_owned();
                    let val = entry
                        .get("val")
                        .ok_or_else(|| "missing elicitation value".to_owned())?;
                    let parsed = match req_str(val, "t")? {
                        "s" => ElicitationValue::String(
                            opt_str(val, "v").unwrap_or_default().to_owned(),
                        ),
                        "ss" => ElicitationValue::Strings(
                            val.get("v")
                                .and_then(Json::as_array)
                                .map(|a| {
                                    a.iter()
                                        .filter_map(Json::as_str)
                                        .map(str::to_owned)
                                        .collect()
                                })
                                .unwrap_or_default(),
                        ),
                        "b" => ElicitationValue::Bool(
                            val.get("v").and_then(Json::as_bool).unwrap_or(false),
                        ),
                        "i" => ElicitationValue::Integer(
                            val.get("v").and_then(Json::as_number).unwrap_or(0.0) as i64,
                        ),
                        "n" => ElicitationValue::Number(
                            val.get("v").and_then(Json::as_number).unwrap_or(0.0),
                        ),
                        other => return Err(format!("unknown elicitation value type: {other}")),
                    };
                    pairs.push((key, parsed));
                }
            }
            Ok(ElicitationResponse::Accept(pairs))
        }
        other => Err(format!("unknown elicitation response kind: {other}")),
    }
}

fn permission_key(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Ask => "ask",
        PermissionMode::AutoReview => "autoReview",
        PermissionMode::FullAccess => "fullAccess",
    }
}

fn parse_permission(key: &str) -> PermissionMode {
    match key {
        "autoReview" => PermissionMode::AutoReview,
        "fullAccess" => PermissionMode::FullAccess,
        _ => PermissionMode::Ask,
    }
}

fn approval_key(decision: ApprovalDecision) -> &'static str {
    match decision {
        ApprovalDecision::Accept => "accept",
        ApprovalDecision::AcceptForSession => "acceptForSession",
        ApprovalDecision::Decline => "decline",
        ApprovalDecision::Cancel => "cancel",
    }
}

fn parse_approval(key: &str) -> ApprovalDecision {
    match key {
        "accept" => ApprovalDecision::Accept,
        "acceptForSession" => ApprovalDecision::AcceptForSession,
        "decline" => ApprovalDecision::Decline,
        _ => ApprovalDecision::Cancel,
    }
}

fn jstr(s: &str) -> Json {
    Json::String(s.to_owned())
}

fn jpath(p: &std::path::Path) -> Json {
    Json::String(p.to_string_lossy().into_owned())
}

fn opt_str<'a>(json: &'a Json, key: &str) -> Option<&'a str> {
    json.get(key).and_then(Json::as_str)
}

fn req_str<'a>(json: &'a Json, key: &str) -> Result<&'a str, String> {
    opt_str(json, key).ok_or_else(|| format!("missing string field: {key}"))
}

fn req_u64(json: &Json, key: &str) -> Result<u64, String> {
    json.get(key)
        .and_then(Json::as_number)
        .map(|n| n.max(0.0) as u64)
        .ok_or_else(|| format!("missing number field: {key}"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn repo_preferences_command_roundtrip_and_legacy() {
        let ui = UiPreferences {
            bots_repo_url: Some("git@host:bots.git".into()),
            bots_auto_sync: false,
            maintenance: crate::maintenance::Policy {
                mode: 2,
                capacity: true,
                excluded: vec!["bot".into()],
                ..Default::default()
            },
            ..UiPreferences::default()
        };
        let msg = ClientMessage::Command(RuntimeCommand::SaveUiPreferences(ui.clone()));
        match decode_client_message(&encode_client_message(&msg)).unwrap() {
            ClientMessage::Command(RuntimeCommand::SaveUiPreferences(decoded)) => {
                assert_eq!(decoded, ui)
            }
            other => panic!("unexpected {other:?}"),
        }
        match decode_client_message(
            r#"{"op":"cmd","command":{"kind":"saveUiPreferences","state":{"version":1,"ui":{}}}}"#,
        )
        .unwrap()
        {
            ClientMessage::Command(RuntimeCommand::SaveUiPreferences(decoded)) => {
                assert!(decoded.bots_auto_sync);
                assert_eq!(decoded.bots_repo_url, None);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    use super::*;
    use crate::types::{BotRecord, BotSessionRecord, ProjectRecord, SavedAgentTab, UiPreferences};
    use winc_agent::Backend;

    #[test]
    fn client_and_server_messages_round_trip_single_line() {
        let cmd = ClientMessage::Command(RuntimeCommand::SaveBots(vec![BotRecord {
            id: "bot-1".to_owned(),
            name: "小秘书".to_owned(),
            avatar: Some("bot".to_owned()),
            color: Some(2),
            backend: Backend::Codex,
            workspace_dir: Some(PathBuf::from("/bots/bot-1")),
            system_prompt: "第一行\n第二行 \"引用\"".to_owned(),
            memory_enabled: false,
            sessions: vec![BotSessionRecord {
                id: "s-1".to_owned(),
                title: "主聊天".to_owned(),
                updated_at: 42,
            }],
            created_at: 10,
        }]));
        let line = encode_client_message(&cmd);
        assert!(!line.contains('\n'));
        let decoded = decode_client_message(&line).expect("decode client msg");
        match decoded {
            ClientMessage::Command(RuntimeCommand::SaveBots(bots)) => {
                assert_eq!(bots.len(), 1);
                assert_eq!(bots[0].avatar.as_deref(), Some("bot"));
                assert_eq!(bots[0].color, Some(2));
                assert_eq!(bots[0].system_prompt, "第一行\n第二行 \"引用\"");
                assert!(!bots[0].memory_enabled);
            }
            other => panic!("unexpected decoded command: {other:?}"),
        }

        let snap = RuntimeSnapshot {
            projects: vec![ProjectRecord {
                root: PathBuf::from("/repo/demo"),
                name: "demo".to_owned(),
                last_opened_at: 99,
                color: Some(4),
                backend: Some(Backend::Claude),
            }],
            ui: UiPreferences {
                bots_root: Some(PathBuf::from("/shared/ade-bots")),
                bots_repo_url: Some("https://example.com/bots.git".into()),
                bots_auto_sync: false,
                maintenance: Default::default(),
                nav_ratio: Some(0.16),
                right_ratio: Some(0.2),
                diff_open: true,
                ipc_enabled: false,
                selected_project: Some(PathBuf::from("/repo/demo")),
                selected_worktree: Some(PathBuf::from("/repo/demo")),
            },
            agent_tabs: vec![SavedAgentTab {
                bot_id: Some("bot-a".into()),
                worktree: PathBuf::from("/repo/demo"),
                backend: Backend::Antigravity,
                session_id: "agy-1".to_owned(),
                title: "测试标签".to_owned(),
                active: true,
                order: 3,
            }],
            initialized: true,
            ..RuntimeSnapshot::default()
        };
        let sline = encode_server_message(&ServerMessage::Welcome {
            snapshot: snap.clone(),
        });
        assert!(!sline.contains('\n'));
        match decode_server_message(&sline).expect("decode server msg") {
            ServerMessage::Welcome { snapshot } => {
                assert_eq!(snapshot.projects, snap.projects);
                assert_eq!(snapshot.agent_tabs, snap.agent_tabs);
                assert_eq!(snapshot.ui.nav_ratio, Some(0.16));
                assert!(snapshot.initialized);
            }
            other => panic!("unexpected server message: {other:?}"),
        }
    }

    #[test]
    fn update_dispatch_status_round_trips() {
        let cmd = ClientMessage::Command(RuntimeCommand::UpdateDispatchStatus {
            dispatch_id: "dispatch-7".to_owned(),
            status: DispatchStatus::Completed,
            summary: Some("完成".to_owned()),
            provider_session_id: Some("thread-1".to_owned()),
            error_code: Some("quota_exceeded".to_owned()),
            retry_at: Some("4:09 AM".to_owned()),
        });
        let line = encode_client_message(&cmd);
        match decode_client_message(&line).expect("decode") {
            ClientMessage::Command(RuntimeCommand::UpdateDispatchStatus {
                dispatch_id,
                status,
                summary,
                provider_session_id,
                error_code,
                retry_at,
            }) => {
                assert_eq!(dispatch_id, "dispatch-7");
                assert_eq!(status, DispatchStatus::Completed);
                assert_eq!(summary.as_deref(), Some("完成"));
                assert_eq!(provider_session_id.as_deref(), Some("thread-1"));
                assert_eq!(error_code.as_deref(), Some("quota_exceeded"));
                assert_eq!(retry_at.as_deref(), Some("4:09 AM"));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
    #[test]
    fn rejects_oversized_ipc_frame() {
        let huge = "a".repeat(MAX_IPC_FRAME + 1);
        assert!(decode_client_message(&huge).is_err());
        assert!(decode_server_message(&huge).is_err());
    }

    #[test]
    fn dispatch_task_and_record_round_trip_with_optional_fields() {
        let cmd = ClientMessage::Command(RuntimeCommand::DispatchTask(DispatchRequest {
            repo: PathBuf::from("/repo/demo"),
            branch: "feat/args".to_owned(),
            base_ref: Some("winc-ade".to_owned()),
            backend: Some(Backend::Codex),
            brief: "run checks".to_owned(),
            from_bot: Some("bot-2".to_owned()),
            worktree_path: Some(PathBuf::from("/repo/demo.worktrees/args")),
            model: Some("gpt-5.4".to_owned()),
            effort: Some("high".to_owned()),
            permissions: Some("auto".to_owned()),
            fallback_backends: vec![Backend::Claude, Backend::OpenCode],
        }));
        let line = encode_client_message(&cmd);
        match decode_client_message(&line).expect("decode dispatchTask") {
            ClientMessage::Command(RuntimeCommand::DispatchTask(req)) => {
                assert_eq!(req.backend, Some(Backend::Codex));
                assert_eq!(req.base_ref.as_deref(), Some("winc-ade"));
                assert_eq!(req.model.as_deref(), Some("gpt-5.4"));
                assert_eq!(req.effort.as_deref(), Some("high"));
                assert_eq!(req.permissions.as_deref(), Some("auto"));
                assert_eq!(
                    req.fallback_backends,
                    vec![Backend::Claude, Backend::OpenCode]
                );
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // 省略 backend 时应解码为 None，由运行时解析默认客户端。
        let omitted_cmd = ClientMessage::Command(RuntimeCommand::DispatchTask(DispatchRequest {
            repo: PathBuf::from("/repo/demo"),
            branch: "feat/default".to_owned(),
            base_ref: None,
            backend: None,
            brief: "use default".to_owned(),
            from_bot: Some("bot-2".to_owned()),
            worktree_path: None,
            model: None,
            effort: None,
            permissions: None,
            fallback_backends: Vec::new(),
        }));
        let omitted_line = encode_client_message(&omitted_cmd);
        match decode_client_message(&omitted_line).expect("decode default dispatchTask") {
            ClientMessage::Command(RuntimeCommand::DispatchTask(req)) => {
                assert_eq!(req.backend, None);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // SetProjectBackend 命令往返。
        let set_cmd = ClientMessage::Command(RuntimeCommand::SetProjectBackend {
            repo: PathBuf::from("/repo/demo"),
            backend: Some(Backend::Antigravity),
        });
        match decode_client_message(&encode_client_message(&set_cmd))
            .expect("decode setProjectBackend")
        {
            ClientMessage::Command(RuntimeCommand::SetProjectBackend { repo, backend }) => {
                assert_eq!(repo, PathBuf::from("/repo/demo"));
                assert_eq!(backend, Some(Backend::Antigravity));
            }
            other => panic!("unexpected command: {other:?}"),
        }
        let clear_cmd = ClientMessage::Command(RuntimeCommand::SetProjectBackend {
            repo: PathBuf::from("/repo/demo"),
            backend: None,
        });
        match decode_client_message(&encode_client_message(&clear_cmd))
            .expect("decode clear setProjectBackend")
        {
            ClientMessage::Command(RuntimeCommand::SetProjectBackend { repo, backend }) => {
                assert_eq!(repo, PathBuf::from("/repo/demo"));
                assert_eq!(backend, None);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // 旧版 dispatchTask JSON 缺失新字段时兼容为 None / 空。
        let legacy_cmd = r#"{"op":"cmd","command":{"kind":"dispatchTask","repo":"/repo","branch":"b","backend":"codex","brief":"hi"}}"#;
        match decode_client_message(legacy_cmd).expect("decode legacy dispatchTask") {
            ClientMessage::Command(RuntimeCommand::DispatchTask(req)) => {
                assert_eq!(req.backend, Some(Backend::Codex));
                assert_eq!(req.base_ref, None);
                assert_eq!(req.model, None);
                assert_eq!(req.effort, None);
                assert_eq!(req.permissions, None);
                assert!(req.fallback_backends.is_empty());
            }
            other => panic!("unexpected command: {other:?}"),
        }

        // DispatchRecord 往返与旧 JSON 兼容。
        let ev = ServerMessage::Event(RuntimeEvent::TaskDispatched(DispatchRecord {
            id: "dispatch-8".to_owned(),
            repo: PathBuf::from("/repo/demo"),
            branch: "feat/args".to_owned(),
            base_ref: Some("winc-ade".to_owned()),
            worktree: PathBuf::from("/repo/demo.worktrees/args"),
            backend: Backend::Antigravity,
            brief: "ship it".to_owned(),
            from_bot: None,
            model: Some("gemini-2.5-pro".to_owned()),
            effort: Some("medium".to_owned()),
            permissions: Some("skip".to_owned()),
            fallback_backends: vec![Backend::Claude],
            session_id: "session-9".to_owned(),
            status: DispatchStatus::Running,
            summary: None,
            error_code: Some("quota_exceeded".to_owned()),
            retry_at: Some("4:09 AM".to_owned()),
            requested_backend: Some(Backend::Codex),
            fallback_reason: Some("quota_exceeded".to_owned()),
            created_at: 10,
            updated_at: 11,
        }));
        let sline = encode_server_message(&ev);
        match decode_server_message(&sline).expect("decode TaskDispatched") {
            ServerMessage::Event(RuntimeEvent::TaskDispatched(rec)) => {
                assert_eq!(rec.base_ref.as_deref(), Some("winc-ade"));
                assert_eq!(rec.model.as_deref(), Some("gemini-2.5-pro"));
                assert_eq!(rec.effort.as_deref(), Some("medium"));
                assert_eq!(rec.permissions.as_deref(), Some("skip"));
                assert_eq!(rec.fallback_backends, vec![Backend::Claude]);
                assert_eq!(rec.error_code.as_deref(), Some("quota_exceeded"));
                assert_eq!(rec.retry_at.as_deref(), Some("4:09 AM"));
                assert_eq!(rec.requested_backend, Some(Backend::Codex));
                assert_eq!(rec.fallback_reason.as_deref(), Some("quota_exceeded"));
            }
            other => panic!("unexpected server message: {other:?}"),
        }

        let legacy_ev = r#"{"op":"event","event":{"kind":"taskDispatched","dispatch":{"id":"dispatch-1","repo":"/r","branch":"b","worktree":"/w","backend":"codex","brief":"hi","sessionId":"session-2","status":"running","createdAt":1,"updatedAt":1}}}"#;
        match decode_server_message(legacy_ev).expect("decode legacy TaskDispatched") {
            ServerMessage::Event(RuntimeEvent::TaskDispatched(rec)) => {
                assert_eq!(rec.base_ref, None);
                assert_eq!(rec.model, None);
                assert_eq!(rec.effort, None);
                assert_eq!(rec.permissions, None);
                assert!(rec.fallback_backends.is_empty());
                assert_eq!(rec.error_code, None);
                assert_eq!(rec.retry_at, None);
                assert_eq!(rec.requested_backend, None);
                assert_eq!(rec.fallback_reason, None);
            }
            other => panic!("unexpected server message: {other:?}"),
        }
    }

    #[test]
    fn bot_item_commands_events_and_snapshot_round_trip() {
        let create = ClientMessage::Command(RuntimeCommand::CreateBotItem(BotItemRequest {
            from_bot: "bot-2".to_owned(),
            to_bot: "bot-3".to_owned(),
            worktree: Some(PathBuf::from("/repo/wt")),
            branch: Some("feat/item".to_owned()),
            kind: BotItemKind::Review,
            title: "审查 Task 16".to_owned(),
            note: "重点看乐观锁".to_owned(),
        }));
        match decode_client_message(&encode_client_message(&create)).expect("decode createBotItem")
        {
            ClientMessage::Command(RuntimeCommand::CreateBotItem(req)) => {
                assert_eq!(req.from_bot, "bot-2");
                assert_eq!(req.to_bot, "bot-3");
                assert_eq!(req.kind, BotItemKind::Review);
                assert_eq!(req.worktree, Some(PathBuf::from("/repo/wt")));
                assert_eq!(req.branch.as_deref(), Some("feat/item"));
                assert_eq!(req.title, "审查 Task 16");
                assert_eq!(req.note, "重点看乐观锁");
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let reassign = ClientMessage::Command(RuntimeCommand::ReassignBotItem {
            id: "item-1".to_owned(),
            to_bot: "bot-4".to_owned(),
            note: Some("转交".to_owned()),
            expected_version: 1,
        });
        match decode_client_message(&encode_client_message(&reassign))
            .expect("decode reassignBotItem")
        {
            ClientMessage::Command(RuntimeCommand::ReassignBotItem {
                id,
                to_bot,
                note,
                expected_version,
            }) => {
                assert_eq!(id, "item-1");
                assert_eq!(to_bot, "bot-4");
                assert_eq!(note.as_deref(), Some("转交"));
                assert_eq!(expected_version, 1);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let complete = ClientMessage::Command(RuntimeCommand::CompleteBotItem {
            id: "item-1".to_owned(),
            verdict: Some(BotItemVerdict::ChangesRequested),
            note: "补测试".to_owned(),
            expected_version: 2,
        });
        match decode_client_message(&encode_client_message(&complete))
            .expect("decode completeBotItem")
        {
            ClientMessage::Command(RuntimeCommand::CompleteBotItem {
                id,
                verdict,
                note,
                expected_version,
            }) => {
                assert_eq!(id, "item-1");
                assert_eq!(verdict, Some(BotItemVerdict::ChangesRequested));
                assert_eq!(note, "补测试");
                assert_eq!(expected_version, 2);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let rec = BotItemRecord {
            id: "item-1".to_owned(),
            from_bot: "bot-2".to_owned(),
            to_bot: "bot-3".to_owned(),
            worktree: None,
            branch: Some("feat/item".to_owned()),
            kind: BotItemKind::Task,
            status: BotItemStatus::Done,
            title: "完成".to_owned(),
            verdict: Some(BotItemVerdict::Pass),
            note: "LGTM".to_owned(),
            version: 2,
            created_at: 100,
            updated_at: 120,
        };
        let ev = ServerMessage::Event(RuntimeEvent::BotItemUpdated(rec.clone()));
        match decode_server_message(&encode_server_message(&ev)).expect("decode botItemUpdated") {
            ServerMessage::Event(RuntimeEvent::BotItemUpdated(got)) => assert_eq!(got, rec),
            other => panic!("unexpected event: {other:?}"),
        }

        let snap = RuntimeSnapshot {
            items: vec![rec.clone()],
            initialized: true,
            ..RuntimeSnapshot::default()
        };
        let sline = encode_server_message(&ServerMessage::Snapshot(snap));
        match decode_server_message(&sline).expect("decode snapshot with items") {
            ServerMessage::Snapshot(got) => assert_eq!(got.items, vec![rec]),
            other => panic!("unexpected snapshot: {other:?}"),
        }

        // 旧快照缺少 items 字段时默认为空。
        let legacy_snap = r#"{"op":"snapshot","snapshot":{"state":{"version":1,"projects":[]},"worktrees":{},"transcripts":{},"initialized":true}}"#;
        match decode_server_message(legacy_snap).expect("decode legacy snapshot") {
            ServerMessage::Snapshot(got) => assert!(got.items.is_empty()),
            other => panic!("unexpected snapshot: {other:?}"),
        }
    }

    #[test]
    fn decode_bot_item_rejects_invalid_version() {
        for bad_version in ["0", "-1", "1.5", r#""1""#] {
            let raw = format!(
                r#"{{"id":"item-1","fromBot":"bot-2","toBot":"bot-3","kind":"task","status":"open","title":"t","version":{bad_version}}}"#
            );
            let json = Json::parse(&raw).expect("parse bot item json");
            let err = decode_bot_item(&json)
                .expect_err(&format!("expected error for version={bad_version}"));
            assert!(err.contains("version"), "unexpected error: {err}");
        }
    }
}

#[cfg(test)]
mod schedule_protocol_tests {
    use super::*;
    use crate::schedule::*;

    #[test]
    fn schedule_commands_events_snapshot_and_store_roundtrip() {
        let commands = [
            RuntimeCommand::RunScheduleNow {
                bot_id: "b".into(),
                schedule_id: "s".into(),
            },
            RuntimeCommand::ToggleScheduleEnabled {
                bot_id: "b".into(),
                schedule_id: "s".into(),
            },
            RuntimeCommand::DeleteSchedule {
                bot_id: "b".into(),
                schedule_id: "s".into(),
            },
            RuntimeCommand::ReloadSchedules,
        ];
        for cmd in commands {
            let wire = encode_command(&cmd);
            assert_eq!(encode_command(&decode_command(&wire).unwrap()), wire);
        }
        assert!(matches!(
            decode_event(&encode_event(&RuntimeEvent::SchedulesChanged)).unwrap(),
            RuntimeEvent::SchedulesChanged
        ));
        let mut state = PersistedState::default();
        for trigger in [ScheduleTriggerKind::Scheduled, ScheduleTriggerKind::Manual] {
            for status in [
                ScheduleRunStatus::Running,
                ScheduleRunStatus::Succeeded,
                ScheduleRunStatus::Failed,
                ScheduleRunStatus::SkippedBusy,
            ] {
                let run = ScheduleRunRecord {
                    id: "sched-run-42".into(),
                    bot_id: "b".into(),
                    schedule_id: "s".into(),
                    schedule_title: "计划".into(),
                    trigger,
                    status,
                    started_at: u64::MAX,
                    finished_at: Some(u64::MAX),
                    session_id: Some("session-41".into()),
                    summary: Some("结果".into()),
                    error_code: Some("failure".into()),
                };
                assert_eq!(
                    decode_event(&encode_event(&RuntimeEvent::ScheduleRunUpdated(
                        run.clone()
                    )))
                    .unwrap(),
                    RuntimeEvent::ScheduleRunUpdated(run.clone())
                );
                state.schedule_history.push(run);
            }
        }
        state.schedule_runs.insert(
            schedule_run_key("b", "s"),
            ScheduleRunState {
                last_run_at: Some(u64::MAX),
                last_status: Some("running".into()),
                next_run_at: Some(100),
            },
        );
        let decoded = decode_state(&encode_state(&state)).unwrap();
        assert_eq!(decoded.schedule_runs, state.schedule_runs);
        assert_eq!(decoded.schedule_history, state.schedule_history);
        let snap = RuntimeSnapshot {
            schedule_runs: state.schedule_runs,
            schedule_history: state.schedule_history,
            ..Default::default()
        };
        let decoded = decode_snapshot(&encode_snapshot(&snap)).unwrap();
        assert_eq!(decoded.schedule_runs, snap.schedule_runs);
        assert_eq!(decoded.schedule_history, snap.schedule_history);
        let old = decode_state(&Json::parse(r#"{"version":1}"#).unwrap()).unwrap();
        assert!(old.schedule_runs.is_empty());
        assert!(old.schedule_history.is_empty());
        let run = ScheduleRunRecord {
            id: "sched-run-1".into(),
            bot_id: "b".into(),
            schedule_id: "s".into(),
            schedule_title: "t".into(),
            trigger: ScheduleTriggerKind::Manual,
            status: ScheduleRunStatus::Running,
            started_at: 1,
            finished_at: None,
            session_id: None,
            summary: None,
            error_code: None,
        };
        assert_eq!(
            crate::store::decode_schedule_run(&crate::store::encode_schedule_run(&run)).unwrap(),
            run
        );
    }
}
