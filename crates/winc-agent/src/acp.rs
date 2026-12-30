use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::mpsc::SyncSender;
use std::time::{Duration, Instant};

use agent_client_protocol_schema::ProtocolVersion;
use agent_client_protocol_schema::v1::{
    CancelNotification, ContentBlock, ImageContent, Implementation, InitializeRequest,
    InitializeResponse, ListSessionsRequest, LoadSessionRequest, NewSessionRequest, PromptRequest,
    PromptResponse, ResumeSessionRequest, StopReason, TextContent,
};
use base64::Engine as _;
use serde_json::{Value, json};

use crate::codex::WireClient;
use crate::*;

const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
const TURN_IDLE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const MAX_TEXT: usize = 256 * 1024;
const MAX_TOOL_OUTPUT: usize = 24 * 1024;
const ACP_AUTH_REQUIRED: i64 = -32000;

enum Request {
    Session,
    Load(String),
    Resume(String),
    Fork,
    History,
    Prompt(String),
    Config(String),
    SetMode(String, String),
    SetModel(String, String),
}

#[derive(Default)]
struct SessionConfigState {
    model_config_id: Option<String>,
    effort_config_id: Option<String>,
    mode_config_id: Option<String>,
    has_legacy_modes: bool,
    has_legacy_models: bool,
    modes: Vec<ModeOption>,
    current_mode: Option<String>,
    models: Vec<Model>,
    current_model: Option<String>,
    current_effort: Option<String>,
}

struct PendingElicitation {
    session: String,
    wire_id: Value,
    deadline: Instant,
}

struct ActiveTurn {
    key: TurnKey,
    message: Option<String>,
    next_message: usize,
    tools: HashMap<String, Item>,
    cancel_deadline: Option<Instant>,
    last_activity: Instant,
    timed_out: bool,
    retried: bool,
}

impl ActiveTurn {
    fn new(key: TurnKey) -> Self {
        Self {
            key,
            message: None,
            next_message: 0,
            tools: HashMap::new(),
            cancel_deadline: None,
            last_activity: Instant::now(),
            timed_out: false,
            retried: false,
        }
    }
}

struct PendingApproval {
    session: String,
    wire_id: Value,
    choices: Vec<(ApprovalDecision, String)>,
    deadline: Instant,
    reviewable: bool,
}

mod loading;
use loading::LoadingSession;

pub(crate) struct AcpClient<'a> {
    root: PathBuf,
    wire: &'a SyncSender<Value>,
    initialize_by: Instant,
    ready: bool,
    images: bool,
    can_list: bool,
    can_load: bool,
    can_resume: bool,
    additional_directories: bool,
    can_fork: bool,
    requests: HashMap<u64, (Instant, Request)>,
    request_roots: HashMap<u64, PathBuf>,
    sessions: HashSet<String>,
    titles: HashMap<String, String>,
    loading: HashMap<String, LoadingSession>,
    pending_updates: HashMap<String, Vec<Event>>,
    configs: HashMap<String, SessionConfigState>,
    turns: HashMap<String, ActiveTurn>,
    approvals: HashMap<u64, PendingApproval>,
    next_approval: u64,
    elicitations: HashMap<u64, PendingElicitation>,
    next_elicitation: u64,
    skip_permissions: bool,
}

impl<'a> AcpClient<'a> {
    pub(crate) fn new(root: PathBuf, wire: &'a SyncSender<Value>) -> Self {
        Self {
            root,
            wire,
            initialize_by: Instant::now() + CONTROL_TIMEOUT,
            ready: false,
            images: false,
            can_list: false,
            can_load: false,
            can_resume: false,
            additional_directories: false,
            can_fork: false,
            requests: HashMap::new(),
            request_roots: HashMap::new(),
            sessions: HashSet::new(),
            titles: HashMap::new(),
            loading: HashMap::new(),
            pending_updates: HashMap::new(),
            configs: HashMap::new(),
            turns: HashMap::new(),
            approvals: HashMap::new(),
            next_approval: 0,
            elicitations: HashMap::new(),
            next_elicitation: 0,
            skip_permissions: false,
        }
    }

    pub(crate) fn with_skip_permissions(mut self, skip_permissions: bool) -> Self {
        self.skip_permissions = skip_permissions;
        self
    }

    pub(crate) fn initialize(&self) -> Result<(), Failure> {
        let mut params = InitializeRequest::new(ProtocolVersion::V1);
        params.client_info = Some(Implementation::new("winc", env!("CARGO_PKG_VERSION")));
        let mut params = serde_json::to_value(params).map_err(|_| Failure::Protocol)?;
        params["clientCapabilities"] = json!({"elicitation": {"form": {}}});
        self.write(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":params}))
    }

    fn write(&self, value: Value) -> Result<(), Failure> {
        self.wire.try_send(value).map_err(|_| Failure::Exited)
    }

    fn request_in(
        &mut self,
        id: u64,
        root_override: Option<&Path>,
        method: &str,
        params: Value,
        request: Request,
    ) -> Result<(), Failure> {
        self.write(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        self.requests
            .insert(id, (Instant::now() + CONTROL_TIMEOUT, request));
        if let Some(root) = root_override {
            self.request_roots.insert(id, root.to_path_buf());
        }
        Ok(())
    }

    fn request(
        &mut self,
        id: u64,
        method: &str,
        params: Value,
        request: Request,
    ) -> Result<(), Failure> {
        self.request_in(id, None, method, params, request)
    }

    fn permission_response(&self, id: &Value, outcome: Value) -> Result<(), Failure> {
        self.write(json!({"jsonrpc":"2.0","id":id,"result":{"outcome":outcome}}))
    }

    fn cancel_approvals(&mut self, session: &str, events: &mut Vec<Event>) -> Result<(), Failure> {
        let keys: Vec<_> = self
            .approvals
            .iter()
            .filter_map(|(&id, approval)| (approval.session == session).then_some(id))
            .collect();
        for id in keys {
            let pending = self.approvals.remove(&id).expect("pending approval");
            self.permission_response(&pending.wire_id, json!({"outcome":"cancelled"}))?;
            events.push(Event::ApprovalResolved(id));
        }
        Ok(())
    }

    fn cancel_elicitations(
        &mut self,
        session: &str,
        events: &mut Vec<Event>,
    ) -> Result<(), Failure> {
        let keys: Vec<_> = self
            .elicitations
            .iter()
            .filter_map(|(&id, item)| (item.session == session).then_some(id))
            .collect();
        for id in keys {
            let pending = self.elicitations.remove(&id).expect("pending elicitation");
            self.elicitation_response(&pending.wire_id, json!({"action": "cancel"}))?;
            events.push(Event::ElicitationResolved(id));
        }
        Ok(())
    }

    fn elicitation_response(&self, id: &Value, result: Value) -> Result<(), Failure> {
        self.write(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    fn elicitation(
        &mut self,
        wire_id: Value,
        params: &Value,
        events: &mut Vec<Event>,
    ) -> Result<(), Failure> {
        let Some(session) = params["sessionId"].as_str().filter(|id| !id.is_empty()) else {
            return self.elicitation_response(&wire_id, json!({"action": "decline"}));
        };
        if self
            .turns
            .get(session)
            .is_some_and(|turn| turn.cancel_deadline.is_some())
        {
            return self.elicitation_response(&wire_id, json!({"action": "cancel"}));
        }
        if params["mode"].as_str() != Some("form") {
            return self.elicitation_response(&wire_id, json!({"action": "decline"}));
        }
        let fields = parse_elicitation_fields(&params["requestedSchema"]);
        if fields.is_empty() {
            return self.elicitation_response(&wire_id, json!({"action": "decline"}));
        }
        let message = prefix(params["message"].as_str().unwrap_or_default(), MAX_TEXT).to_owned();
        let id = self.next_elicitation;
        self.next_elicitation += 1;
        self.elicitations.insert(
            id,
            PendingElicitation {
                session: session.into(),
                wire_id,
                deadline: Instant::now() + Duration::from_secs(300),
            },
        );
        events.push(Event::Elicitation(Elicitation {
            id,
            session: session.into(),
            message,
            fields,
        }));
        Ok(())
    }

    fn apply_session_config(&mut self, session: &str, payload: &Value, events: &mut Vec<Event>) {
        let cfg = self.configs.entry(session.into()).or_default();
        let mut saw_config_mode = false;
        let mut saw_config_model = false;

        if let Some(options) = payload["configOptions"].as_array() {
            let mut mode_opt = None;
            let mut model_opt = None;
            let mut effort_opt = None;
            let mut fallback_effort_opt = None;
            for option in options {
                let Some(id) = option["id"].as_str() else {
                    continue;
                };
                let category = option["category"].as_str();
                match category {
                    Some("mode") => mode_opt = Some((id, option)),
                    Some("model") => model_opt = Some((id, option)),
                    Some("thought_level") => effort_opt = Some((id, option)),
                    Some("model_config")
                        if matches!(id, "thought_level" | "thinking" | "reasoning_effort") =>
                    {
                        fallback_effort_opt = Some((id, option));
                    }
                    None if id == "mode" => mode_opt = Some((id, option)),
                    None if id == "model" => model_opt = Some((id, option)),
                    None if id == "thought_level" => effort_opt = Some((id, option)),
                    None if matches!(id, "thinking" | "reasoning_effort") => {
                        fallback_effort_opt = Some((id, option));
                    }
                    _ => {}
                }
            }
            let effort_opt = effort_opt.or(fallback_effort_opt);

            if let Some((id, option)) = mode_opt {
                saw_config_mode = true;
                cfg.mode_config_id = Some(id.to_owned());
                cfg.modes = parse_select_options(option)
                    .into_iter()
                    .map(|(value, name, description)| ModeOption {
                        id: value,
                        name,
                        description,
                    })
                    .collect();
                cfg.current_mode = option["currentValue"].as_str().map(str::to_owned);
                events.push(Event::SessionModes(
                    session.into(),
                    cfg.modes.clone(),
                    cfg.current_mode.clone(),
                ));
            }

            let effort_state = if let Some((id, option)) = effort_opt {
                cfg.effort_config_id = Some(id.to_owned());
                let list = parse_select_options(option)
                    .into_iter()
                    .map(|(value, _, _)| value)
                    .collect::<Vec<_>>();
                let current = option["currentValue"].as_str().map(str::to_owned);
                Some((list, current))
            } else {
                if model_opt.is_some() {
                    cfg.effort_config_id = None;
                }
                None
            };

            if let Some((id, option)) = model_opt {
                saw_config_model = true;
                cfg.model_config_id = Some(id.to_owned());
                let current_model = option["currentValue"].as_str().map(str::to_owned);
                let (efforts, current_effort) = effort_state.unwrap_or_default();
                cfg.current_model.clone_from(&current_model);
                cfg.current_effort.clone_from(&current_effort);
                cfg.models = parse_select_options(option)
                    .into_iter()
                    .map(|(value, name, _)| {
                        let active = current_model.as_deref() == Some(value.as_str());
                        Model {
                            id: value,
                            name,
                            efforts: if active { efforts.clone() } else { Vec::new() },
                            default_effort: if active { current_effort.clone() } else { None },
                            is_default: false,
                        }
                    })
                    .collect();
                events.push(Event::SessionModels {
                    session: session.into(),
                    models: cfg.models.clone(),
                    current_model,
                    current_effort,
                });
            } else if let Some((efforts, current_effort)) = effort_state {
                saw_config_model = true;
                cfg.current_effort.clone_from(&current_effort);
                for model in &mut cfg.models {
                    let active = cfg.current_model.as_deref() == Some(model.id.as_str());
                    if active {
                        model.efforts.clone_from(&efforts);
                        model.default_effort.clone_from(&current_effort);
                    }
                }
                if !cfg.models.is_empty() {
                    events.push(Event::SessionModels {
                        session: session.into(),
                        models: cfg.models.clone(),
                        current_model: cfg.current_model.clone(),
                        current_effort,
                    });
                }
            }
        }

        if !saw_config_mode && let Some(modes) = payload["modes"]["availableModes"].as_array() {
            cfg.has_legacy_modes = true;
            cfg.modes = modes
                .iter()
                .filter_map(|mode| {
                    let id = mode["id"].as_str()?;
                    let name = mode["name"].as_str().unwrap_or(id);
                    let description = mode["description"].as_str().unwrap_or_default();
                    Some(ModeOption {
                        id: prefix(id, 128).into(),
                        name: prefix(name, 128).into(),
                        description: prefix(description, 512).into(),
                    })
                })
                .collect();
            cfg.current_mode = payload["modes"]["currentModeId"]
                .as_str()
                .map(str::to_owned);
            if !cfg.modes.is_empty() {
                events.push(Event::SessionModes(
                    session.into(),
                    cfg.modes.clone(),
                    cfg.current_mode.clone(),
                ));
            }
        }

        if !saw_config_model && let Some(models) = payload["models"]["availableModels"].as_array() {
            cfg.has_legacy_models = true;
            cfg.current_model = payload["models"]["currentModelId"]
                .as_str()
                .map(str::to_owned);
            cfg.current_effort = None;
            cfg.models = models
                .iter()
                .filter_map(|model| {
                    let id = model["modelId"].as_str()?;
                    let name = model["name"].as_str().unwrap_or(id);
                    Some(Model {
                        id: prefix(id, 128).into(),
                        name: prefix(name, 256).into(),
                        efforts: Vec::new(),
                        default_effort: None,
                        is_default: false,
                    })
                })
                .collect();
            if !cfg.models.is_empty() {
                events.push(Event::SessionModels {
                    session: session.into(),
                    models: cfg.models.clone(),
                    current_model: cfg.current_model.clone(),
                    current_effort: None,
                });
            }
        }
    }

    fn permission(
        &mut self,
        wire_id: Value,
        params: &Value,
        events: &mut Vec<Event>,
    ) -> Result<(), Failure> {
        let Some(session) = params["sessionId"].as_str() else {
            return self.permission_response(&wire_id, json!({"outcome":"cancelled"}));
        };
        let Some(turn) = self
            .turns
            .get(session)
            .filter(|turn| turn.cancel_deadline.is_none())
        else {
            return self.permission_response(&wire_id, json!({"outcome":"cancelled"}));
        };
        let Some(tool_id) = params["toolCall"]["toolCallId"].as_str() else {
            return self.permission_response(&wire_id, json!({"outcome":"cancelled"}));
        };
        let mut choices = Vec::new();
        if let Some(options) = params["options"].as_array() {
            for option in options {
                let decision = match option["kind"].as_str() {
                    Some("allow_once") => ApprovalDecision::Accept,
                    Some("allow_always") => ApprovalDecision::AcceptForSession,
                    Some("reject_once") => ApprovalDecision::Decline,
                    _ => continue,
                };
                if let Some(id) = option["optionId"].as_str()
                    && !choices.iter().any(|(kind, _)| *kind == decision)
                {
                    choices.push((decision, id.to_owned()));
                }
            }
        }
        // Orca fullAccessAnswersRequests parity: even when launched with
        // `--dangerously-skip-permissions`, `agy acp` may still emit
        // `session/request_permission` for sensitive/outside-workspace paths.
        // Auto-answer with the first `allow_once` option; fall back to the
        // normal approval prompt if no `allow_once` option is offered.
        if self.skip_permissions
            && let Some((_, option_id)) = choices
                .iter()
                .find(|(decision, _)| *decision == ApprovalDecision::Accept)
        {
            self.permission_response(
                &wire_id,
                json!({"outcome":"selected","optionId":option_id}),
            )?;
            if let Some(turn) = self.turns.get_mut(session) {
                turn.last_activity = Instant::now();
            }
            return Ok(());
        }
        let tool = &params["toolCall"];
        let name = tool["title"]
            .as_str()
            .or_else(|| turn.tools.get(tool_id).map(|item| item.text.as_str()))
            .unwrap_or_default();
        let detail = ["rawInput", "content", "locations"]
            .into_iter()
            .filter(|field| !tool[field].is_null())
            .map(|field| serde_json::to_string_pretty(&tool[field]).unwrap_or_default())
            .collect::<Vec<_>>()
            .join("\n");
        let details = format!("{name}\n{detail}");
        let reviewable = !name.trim().is_empty() && details.len() <= MAX_TEXT;
        let id = self.next_approval;
        self.next_approval += 1;
        let decisions = choices
            .iter()
            .map(|(decision, _)| *decision)
            .chain(std::iter::once(ApprovalDecision::Cancel))
            .collect();
        self.approvals.insert(
            id,
            PendingApproval {
                session: session.into(),
                wire_id,
                choices,
                deadline: Instant::now() + Duration::from_secs(300),
                reviewable,
            },
        );
        events.push(Event::Approval(Approval {
            id,
            turn: turn.key.clone(),
            item: tool_key(tool_id),
            kind: ApprovalKind::Permissions,
            details: prefix(&details, MAX_TEXT).into(),
            command: None,
            reviewable,
            decisions,
        }));
        Ok(())
    }

    fn defer_or_emit(
        &mut self,
        session: &str,
        incoming: impl IntoIterator<Item = Event>,
        events: &mut Vec<Event>,
    ) {
        if let Some(loading) = self.loading.get_mut(session) {
            loading.deferred_events.extend(incoming);
            return;
        }
        let awaiting_open = !self.sessions.contains(session)
            && self.requests.values().any(|(_, req)| match req {
                Request::Session => true,
                Request::Resume(id) | Request::Load(id) => id == session,
                _ => false,
            });
        if awaiting_open {
            if self.pending_updates.len() < 16 || self.pending_updates.contains_key(session) {
                let queue = self.pending_updates.entry(session.to_owned()).or_default();
                for event in incoming {
                    if queue.len() >= 64 {
                        break;
                    }
                    queue.push(event);
                }
            }
        } else {
            events.extend(incoming);
        }
    }

    fn update(&mut self, params: &Value, events: &mut Vec<Event>) {
        let Some(session) = params["sessionId"].as_str() else {
            return;
        };
        if let Some(loading) = self.loading.get(session)
            && let Some((deadline, _)) = self.requests.get_mut(&loading.request_id)
        {
            *deadline = Instant::now() + CONTROL_TIMEOUT;
        }
        let update = &params["update"];
        // Configuration/usage heartbeats do not mean a stalled prompt is progressing.
        let progress = match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk" | "agent_thought_chunk") => {
                content_text(&update["content"]).is_some()
            }
            Some("tool_call" | "tool_call_update") => update["toolCallId"].is_string(),
            Some("plan") => update["entries"].is_array(),
            _ => false,
        };
        if progress && let Some(turn) = self.turns.get_mut(session) {
            turn.last_activity = Instant::now();
        }
        let is_loading = self.loading.contains_key(session);
        match update["sessionUpdate"].as_str() {
            Some("session_info_update") => {
                if let Some(title) = update["title"].as_str() {
                    let trimmed = title.trim();
                    let bounded: String = prefix(trimmed, 1024).into();
                    if !bounded.is_empty() {
                        self.titles.insert(session.into(), bounded.clone());
                    }
                    if !is_loading {
                        self.defer_or_emit(
                            session,
                            [Event::SessionTitle(session.into(), Some(bounded))],
                            events,
                        );
                    }
                }
                return;
            }
            Some("config_option_update") => {
                let mut config_events = Vec::new();
                self.apply_session_config(session, update, &mut config_events);
                self.defer_or_emit(session, config_events, events);
                return;
            }
            Some("current_mode_update") => {
                if let Some(mode_id) = update["currentModeId"].as_str() {
                    let cfg = self.configs.entry(session.into()).or_default();
                    cfg.current_mode = Some(mode_id.to_owned());
                    let event = Event::SessionModes(
                        session.into(),
                        cfg.modes.clone(),
                        cfg.current_mode.clone(),
                    );
                    self.defer_or_emit(session, [event], events);
                }
                return;
            }
            Some("available_commands_update") => {
                if let Some(entries) = update["availableCommands"].as_array() {
                    let commands = parse_available_commands(entries);
                    let event = Event::SessionCommands(session.into(), commands);
                    self.defer_or_emit(session, [event], events);
                }
                return;
            }
            Some("usage_update") => {
                let mut usage_events = Vec::new();
                if let (Some(used), Some(size)) = (update["used"].as_u64(), update["size"].as_u64())
                {
                    let key = self.turns.get(session).map_or_else(
                        || TurnKey {
                            session: session.into(),
                            turn: String::new(),
                        },
                        |turn| turn.key.clone(),
                    );
                    usage_events.push(Event::Tokens(key, used, used, Some(size)));
                }
                if let (Some(amount), Some(currency)) = (
                    update["cost"]["amount"].as_f64(),
                    update["cost"]["currency"].as_str(),
                ) {
                    usage_events.push(Event::SessionCost(
                        session.into(),
                        amount,
                        prefix(currency, 32).into(),
                    ));
                }
                self.defer_or_emit(session, usage_events, events);
                return;
            }
            _ => {}
        }
        if let Some(loading) = self.loading.get_mut(session) {
            loading.record_update(session, update);
            return;
        }
        let Some(turn) = self.turns.get_mut(session) else {
            return;
        };
        match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                let Some(text) = content_text(&update["content"]) else {
                    return;
                };
                let id = if let Some(id) = update["messageId"].as_str() {
                    format!("message:{id}")
                } else {
                    turn.message
                        .get_or_insert_with(|| {
                            turn.next_message += 1;
                            format!("message-local:{}", turn.next_message)
                        })
                        .clone()
                };
                events.push(Event::Delta(
                    turn.key.clone(),
                    id,
                    DeltaKind::Message,
                    prefix(text, MAX_TEXT).into(),
                ));
            }
            Some("tool_call" | "tool_call_update") => {
                let Some(id) = update["toolCallId"].as_str() else {
                    return;
                };
                turn.message = None;
                if !turn.tools.contains_key(id) && turn.tools.len() >= 128 {
                    return;
                }
                let item = turn
                    .tools
                    .entry(id.into())
                    .or_insert_with(|| make_item(tool_key(id), ItemKind::Tool, String::new()));
                apply_tool_update(item, update);
                let done = matches!(item.status.as_str(), "completed" | "failed");
                events.push(Event::Item(turn.key.clone(), item.clone(), done));
            }
            Some("plan") => {
                if let Some(text) = format_plan_entries(update) {
                    events.push(Event::Item(
                        turn.key.clone(),
                        make_item("plan".into(), ItemKind::Plan, text),
                        false,
                    ));
                }
            }
            _ => {}
        }
    }
}

impl WireClient for AcpClient<'_> {
    fn ready(&self) -> bool {
        self.ready
    }

    fn command(
        &mut self,
        id: u64,
        command: Command,
        events: &mut Vec<Event>,
    ) -> Result<(), Failure> {
        self.command_with_root(id, command, None, events)
    }

    fn command_in(
        &mut self,
        id: u64,
        command: Command,
        root: &Path,
        events: &mut Vec<Event>,
    ) -> Result<(), Failure> {
        self.command_with_root(id, command, Some(root), events)
    }

    fn receive(&mut self, value: Value, events: &mut Vec<Event>) -> Result<(), Failure> {
        self.receive_impl(value, events)
    }

    fn expire(&mut self, events: &mut Vec<Event>) -> Result<(), Failure> {
        self.expire_impl(events)
    }
}

impl AcpClient<'_> {
    fn command_with_root(
        &mut self,
        id: u64,
        command: Command,
        root_override: Option<&Path>,
        events: &mut Vec<Event>,
    ) -> Result<(), Failure> {
        let target_root = root_override.unwrap_or(&self.root).to_path_buf();
        match command {
            Command::NewSession | Command::NewBotSession(..) if self.requests.len() < 64 => {
                let mut params = json!(NewSessionRequest::new(&target_root));
                if self.additional_directories
                    && let Command::NewBotSession(project, home) = command
                    && let Some(home) = crate::bound_home(&target_root, (project, home))
                {
                    params["additionalDirectories"] = json!([home]);
                }
                self.request_in(
                    id,
                    root_override,
                    "session/new",
                    params,
                    Request::Session,
                )?;
            }
            Command::Send {
                session,
                text,
                context,
                images,
                ..
            } if self.sessions.contains(&session)
                && !self.turns.contains_key(&session)
                && self.requests.len() < 64
                && (images.is_empty() || self.images) =>
            {
                let mut prompt = Vec::with_capacity(images.len() + 2);
                if let Some(ctx) = context.filter(|c| !c.trim().is_empty()) {
                    prompt.push(ContentBlock::Text(TextContent::new(ctx)));
                }
                prompt.push(ContentBlock::Text(TextContent::new(text.clone())));
                for image in images {
                    prompt.push(ContentBlock::Image(ImageContent::new(
                        base64::engine::general_purpose::STANDARD.encode(image),
                        "image/png",
                    )));
                }
                self.request(
                    id,
                    "session/prompt",
                    json!(PromptRequest::new(session.clone(), prompt)),
                    Request::Prompt(session.clone()),
                )?;
                let key = TurnKey {
                    session: session.clone(),
                    turn: id.to_string(),
                };
                self.turns.insert(session, ActiveTurn::new(key.clone()));
                events.push(Event::TurnStarted(Some(id), key.clone()));
                events.push(Event::Item(
                    key,
                    make_item("user".into(), ItemKind::User, text),
                    true,
                ));
            }
            Command::ForkSession(session) if self.can_fork && self.requests.len() < 64 => {
                self.request_in(
                    id,
                    root_override,
                    "session/fork",
                    json!({"sessionId": session, "cwd": target_root, "mcpServers": []}),
                    Request::Fork,
                )?;
            }
            Command::Stop(key)
                if self
                    .turns
                    .get(&key.session)
                    .is_some_and(|turn| turn.key == key) =>
            {
                self.write(json!({"jsonrpc":"2.0","method":"session/cancel","params":CancelNotification::new(key.session.clone())}))?;
                let turn = self.turns.get_mut(&key.session).expect("active turn");
                turn.cancel_deadline
                    .get_or_insert(Instant::now() + CONTROL_TIMEOUT);
                // A manual stop overrides automatic recovery, including an in-flight cancel.
                turn.timed_out = false;
                self.cancel_approvals(&key.session, events)?;
                self.cancel_elicitations(&key.session, events)?;
                events.push(Event::Acknowledged(id));
            }
            Command::Approve { approval, decision } => {
                let Some(pending) = self.approvals.get(&approval) else {
                    events.push(Event::RequestFailed(id, Failure::Rejected(-32602)));
                    return Ok(());
                };
                if decision == ApprovalDecision::Cancel {
                    let session = pending.session.clone();
                    if let Some(turn) = self.turns.get(&session) {
                        return self.command(id, Command::Stop(turn.key.clone()), events);
                    }
                }
                let option = pending
                    .choices
                    .iter()
                    .find(|(choice, _)| *choice == decision)
                    .filter(|_| !decision.grants() || pending.reviewable);
                if let Some((_, option)) = option {
                    self.permission_response(
                        &pending.wire_id,
                        json!({"outcome":"selected","optionId":option}),
                    )?;
                    if let Some(turn) = self.turns.get_mut(&pending.session) {
                        turn.last_activity = Instant::now();
                    }
                    self.approvals.remove(&approval);
                    events.push(Event::ApprovalResolved(approval));
                    events.push(Event::Acknowledged(id));
                } else {
                    events.push(Event::RequestFailed(id, Failure::Rejected(-32602)));
                }
            }
            Command::SetMode { session, mode }
                if self.sessions.contains(&session) && self.requests.len() < 64 =>
            {
                let cfg = self.configs.get(&session);
                if let Some(config_id) = cfg.and_then(|c| c.mode_config_id.clone()) {
                    self.request(
                        id,
                        "session/set_config_option",
                        json!({"sessionId": session, "configId": config_id, "value": mode}),
                        Request::Config(session),
                    )?;
                } else if cfg.is_some_and(|c| c.has_legacy_modes) {
                    self.request(
                        id,
                        "session/set_mode",
                        json!({"sessionId": session, "modeId": mode}),
                        Request::SetMode(session, mode),
                    )?;
                } else {
                    events.push(Event::RequestFailed(id, Failure::Rejected(-32601)));
                }
            }
            Command::SetModel { session, model }
                if self.sessions.contains(&session) && self.requests.len() < 64 =>
            {
                let cfg = self.configs.get(&session);
                if let Some(config_id) = cfg.and_then(|c| c.model_config_id.clone()) {
                    self.request(
                        id,
                        "session/set_config_option",
                        json!({"sessionId": session, "configId": config_id, "value": model}),
                        Request::Config(session),
                    )?;
                } else if cfg.is_some_and(|c| c.has_legacy_models) {
                    self.request(
                        id,
                        "session/set_model",
                        json!({"sessionId": session, "modelId": model}),
                        Request::SetModel(session, model),
                    )?;
                } else {
                    events.push(Event::RequestFailed(id, Failure::Rejected(-32601)));
                }
            }
            Command::SetEffort { session, effort }
                if self.sessions.contains(&session) && self.requests.len() < 64 =>
            {
                if let Some(config_id) = self
                    .configs
                    .get(&session)
                    .and_then(|c| c.effort_config_id.clone())
                {
                    self.request(
                        id,
                        "session/set_config_option",
                        json!({"sessionId": session, "configId": config_id, "value": effort}),
                        Request::Config(session),
                    )?;
                } else {
                    events.push(Event::RequestFailed(id, Failure::Rejected(-32601)));
                }
            }
            Command::AnswerElicitation {
                elicitation,
                response,
            } => {
                let Some(pending) = self.elicitations.remove(&elicitation) else {
                    events.push(Event::RequestFailed(id, Failure::Rejected(-32602)));
                    return Ok(());
                };
                let wire_result = match response {
                    ElicitationResponse::Accept(entries) => {
                        let mut content = serde_json::Map::new();
                        for (key, value) in entries {
                            let val = match value {
                                ElicitationValue::String(s) => Value::String(s),
                                ElicitationValue::Strings(list) => {
                                    Value::Array(list.into_iter().map(Value::String).collect())
                                }
                                ElicitationValue::Bool(b) => Value::Bool(b),
                                ElicitationValue::Integer(n) => json!(n),
                                ElicitationValue::Number(n) => json!(n),
                            };
                            content.insert(key, val);
                        }
                        json!({"action": "accept", "content": content})
                    }
                    ElicitationResponse::Decline => json!({"action": "decline"}),
                    ElicitationResponse::Cancel => json!({"action": "cancel"}),
                };
                self.elicitation_response(&pending.wire_id, wire_result)?;
                if let Some(turn) = self.turns.get_mut(&pending.session) {
                    turn.last_activity = Instant::now();
                }
                events.push(Event::ElicitationResolved(elicitation));
                events.push(Event::Acknowledged(id));
            }
            Command::Resume(session) if self.sessions.contains(&session) => {
                events.push(Event::SessionOpened(
                    id,
                    self.session(session, &target_root),
                    vec![],
                    None,
                ));
            }
            Command::Resume(session)
                if self.can_load
                    && !self.loading.contains_key(&session)
                    && self.requests.len() < 64 =>
            {
                self.request_in(
                    id,
                    root_override,
                    "session/load",
                    json!(LoadSessionRequest::new(session.clone(), target_root)),
                    Request::Load(session.clone()),
                )?;
                self.loading.insert(session, LoadingSession::new(id));
            }
            Command::Resume(session) if self.can_resume && self.requests.len() < 64 => {
                self.request_in(
                    id,
                    root_override,
                    "session/resume",
                    json!(ResumeSessionRequest::new(session.clone(), target_root)),
                    Request::Resume(session),
                )?;
            }
            Command::History(cursor) if self.can_list && self.requests.len() < 64 => {
                self.request_in(
                    id,
                    root_override,
                    "session/list",
                    json!(ListSessionsRequest::new().cwd(target_root).cursor(cursor)),
                    Request::History,
                )?;
            }
            Command::History(_) if !self.can_list => {
                events.push(Event::History(id, vec![], None));
            }
            Command::Models(_) => events.push(Event::Models(id, vec![], None)),
            Command::Skills => events.push(Event::Skills(id, vec![])),
            Command::RateLimits => events.push(Event::RateLimits(vec![])),
            _ => events.push(Event::RequestFailed(id, Failure::Rejected(-32601))),
        }
        Ok(())
    }

    fn receive_impl(&mut self, value: Value, events: &mut Vec<Event>) -> Result<(), Failure> {
        if let Some(method) = value["method"].as_str() {
            if let Some(id) = value
                .get("id")
                .filter(|id| id.is_number() || id.is_string())
            {
                if method == "session/request_permission" {
                    self.permission(id.clone(), &value["params"], events)?;
                } else if method == "elicitation/create" {
                    self.elicitation(id.clone(), &value["params"], events)?;
                } else {
                    self.write(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}))?;
                }
            } else if method == "session/update" {
                self.update(&value["params"], events);
            }
            return Ok(());
        }
        // Recovery uses a separate wire ID so a late original response cannot
        // accidentally finish the retried prompt. The local request/turn ID stays stable.
        let retry_id = value["id"]
            .as_str()
            .and_then(|id| id.strip_prefix("winc-retry:"))
            .and_then(|id| id.parse::<u64>().ok());
        let Some(id) = value["id"].as_u64().or(retry_id) else {
            return Ok(());
        };
        let expects_retry = self.requests.get(&id).is_some_and(|(_, request)| {
            matches!(request, Request::Prompt(session) if self.turns.get(session).is_some_and(|turn| turn.retried))
        });
        if retry_id.is_some() != expects_retry {
            return Ok(());
        }
        let error = value["error"]["code"].as_i64();
        let result = &value["result"];
        if id == 0 && !self.ready {
            if let Some(code) = error {
                return Err(Failure::Rejected(code));
            }
            let handshake: InitializeResponse =
                serde_json::from_value(result.clone()).map_err(|_| Failure::Protocol)?;
            if handshake.protocol_version != ProtocolVersion::V1 {
                return Err(Failure::Protocol);
            }
            self.images = handshake.agent_capabilities.prompt_capabilities.image;
            self.can_list = handshake
                .agent_capabilities
                .session_capabilities
                .list
                .is_some();
            self.can_load = handshake.agent_capabilities.load_session
                || result["agentCapabilities"]["sessionCapabilities"]["load"].is_object();
            self.additional_directories =
                result["agentCapabilities"]["sessionCapabilities"]["additionalDirectories"].is_object();
            self.can_resume = handshake
                .agent_capabilities
                .session_capabilities
                .resume
                .is_some();
            self.can_fork = result["agentCapabilities"]["sessionCapabilities"]["fork"].is_object();
            self.ready = true;
            events.push(Event::ImageInput(self.images));
            events.push(Event::Capabilities(Capabilities {
                compact: false,
                fork: self.can_fork,
                rename: false,
                archive: false,
                review: false,
                plan_mode: false,
            }));
            events.push(Event::Ready {
                login_required: false,
            });
            return Ok(());
        }
        let Some((_, request)) = self.requests.remove(&id) else {
            self.request_roots.remove(&id);
            return Ok(());
        };
        let req_root_owned = self.request_roots.remove(&id);
        let req_root = req_root_owned.as_deref().unwrap_or(&self.root);
        match request {
            Request::Session | Request::Fork => {
                if let Some(session) = result["sessionId"].as_str().filter(|id| !id.is_empty()) {
                    let session_id = session.to_owned();
                    self.sessions.insert(session_id.clone());
                    events.push(Event::SessionOpened(
                        id,
                        self.session(session_id.clone(), req_root),
                        vec![],
                        None,
                    ));
                    if let Some(early) = self.pending_updates.remove(&session_id) {
                        events.extend(early);
                    }
                    self.emit_session_meta(&session_id, result, events);
                } else {
                    self.reject_or_auth(id, error, events);
                }
            }
            Request::Load(session_id) => {
                let loading = self.loading.remove(&session_id);
                if let Some(code) = error {
                    if code != ACP_AUTH_REQUIRED && self.can_resume {
                        self.request_in(
                            id,
                            req_root_owned.as_deref(),
                            "session/resume",
                            json!(ResumeSessionRequest::new(
                                session_id.clone(),
                                req_root.to_path_buf()
                            )),
                            Request::Resume(session_id),
                        )?;
                    } else {
                        self.pending_updates.remove(&session_id);
                        self.reject_or_auth(id, error, events);
                    }
                } else {
                    self.sessions.insert(session_id.clone());
                    let (turns, deferred, trimmed_turns) =
                        loading.map_or_else(|| (Vec::new(), Vec::new(), 0), LoadingSession::finish);
                    let kept_turns = turns.len();
                    events.push(Event::SessionOpened(
                        id,
                        self.session(session_id.clone(), req_root),
                        turns,
                        None,
                    ));
                    if trimmed_turns > 0 {
                        events.push(Event::SessionHistoryTrimmed {
                            session: session_id.clone(),
                            kept_turns,
                            trimmed_turns,
                        });
                    }
                    events.extend(deferred);
                    if let Some(early) = self.pending_updates.remove(&session_id) {
                        events.extend(early);
                    }
                    self.emit_session_meta(&session_id, result, events);
                }
            }
            Request::Resume(session_id) => {
                if error.is_some() {
                    self.pending_updates.remove(&session_id);
                    self.reject_or_auth(id, error, events);
                } else {
                    self.sessions.insert(session_id.clone());
                    events.push(Event::SessionOpened(
                        id,
                        self.session(session_id.clone(), req_root),
                        vec![],
                        None,
                    ));
                    if let Some(early) = self.pending_updates.remove(&session_id) {
                        events.extend(early);
                    }
                    self.emit_session_meta(&session_id, result, events);
                }
            }
            Request::History => {
                if error.is_some() {
                    self.reject_or_auth(id, error, events);
                } else if let Some(entries) = result["sessions"].as_array() {
                    let mut sessions = Vec::new();
                    for entry in entries {
                        let Some(session_id) =
                            entry["sessionId"].as_str().filter(|s| !s.is_empty())
                        else {
                            continue;
                        };
                        let matches_root = match entry["cwd"].as_str().filter(|s| !s.is_empty()) {
                            Some(cwd) => {
                                same_root(&normalize_acp_path(cwd), req_root)
                                    || entry["additionalDirectories"].as_array().is_some_and(
                                        |dirs| {
                                            dirs.iter().filter_map(Value::as_str).any(|dir| {
                                                same_root(&normalize_acp_path(dir), req_root)
                                            })
                                        },
                                    )
                            }
                            None => true,
                        };
                        if !matches_root {
                            continue;
                        }
                        let title = entry["title"]
                            .as_str()
                            .or_else(|| entry["summary"].as_str())
                            .map(str::trim)
                            .filter(|title| !title.is_empty())
                            .map(|title| prefix(title, 512).to_owned())
                            .unwrap_or_default();
                        if !title.is_empty() {
                            self.titles.insert(session_id.to_owned(), title.clone());
                        }
                        let updated_at_raw = entry["updatedAt"]
                            .as_str()
                            .filter(|ts| !ts.is_empty())
                            .map(str::to_owned);
                        let updated_at = crate::parse_timestamp_secs(&entry["updatedAt"])
                            .or_else(|| crate::parse_timestamp_secs(&entry["createdAt"]));
                        sessions.push((
                            updated_at_raw,
                            Session {
                                id: session_id.to_owned(),
                                cwd: req_root.to_path_buf(),
                                title,
                                model: None,
                                effort: None,
                                updated_at,
                            },
                        ));
                    }
                    if sessions.iter().any(|(updated, _)| updated.is_some()) {
                        sessions.sort_by(|(a, _), (b, _)| b.cmp(a));
                    }
                    let sessions = sessions.into_iter().map(|(_, s)| s).collect();
                    let next_cursor = result["nextCursor"]
                        .as_str()
                        .filter(|cursor| !cursor.is_empty())
                        .map(str::to_owned);
                    events.push(Event::History(id, sessions, next_cursor));
                } else {
                    events.push(Event::RequestFailed(id, Failure::Protocol));
                }
            }
            Request::Config(session) => {
                if let Some(code) = error {
                    events.push(Event::RequestFailed(id, Failure::Rejected(code)));
                } else {
                    self.apply_session_config(&session, result, events);
                    events.push(Event::Acknowledged(id));
                }
            }
            Request::SetMode(session, mode) => {
                if let Some(code) = error {
                    events.push(Event::RequestFailed(id, Failure::Rejected(code)));
                } else {
                    let cfg = self.configs.entry(session.clone()).or_default();
                    cfg.current_mode = Some(mode);
                    events.push(Event::SessionModes(
                        session,
                        cfg.modes.clone(),
                        cfg.current_mode.clone(),
                    ));
                    events.push(Event::Acknowledged(id));
                }
            }
            Request::SetModel(session, model) => {
                if let Some(code) = error {
                    events.push(Event::RequestFailed(id, Failure::Rejected(code)));
                } else {
                    let cfg = self.configs.entry(session.clone()).or_default();
                    cfg.current_model = Some(model);
                    events.push(Event::SessionModels {
                        session,
                        models: cfg.models.clone(),
                        current_model: cfg.current_model.clone(),
                        current_effort: cfg.current_effort.clone(),
                    });
                    events.push(Event::Acknowledged(id));
                }
            }
            Request::Prompt(session) => {
                self.cancel_approvals(&session, events)?;
                self.cancel_elicitations(&session, events)?;
                let Some(mut turn) = self.turns.remove(&session) else {
                    return Ok(());
                };
                let mut status = match serde_json::from_value::<PromptResponse>(result.clone())
                    .map(|r| r.stop_reason)
                {
                    Ok(StopReason::EndTurn) => TurnStatus::Completed,
                    Ok(StopReason::Cancelled) => TurnStatus::Interrupted,
                    _ => TurnStatus::Failed,
                };
                let retry_exhausted =
                    turn.timed_out && turn.retried && status == TurnStatus::Interrupted;
                if turn.timed_out && status == TurnStatus::Interrupted {
                    if !turn.retried {
                        // Retain the UI turn and transcript. Never issue a second
                        // prompt until cancellation is confirmed by its terminal reply.
                        self.write(json!({
                            "jsonrpc": "2.0",
                            "id": format!("winc-retry:{id}"),
                            "method": "session/prompt",
                            "params": PromptRequest::new(
                                session.clone(),
                                vec![ContentBlock::Text(TextContent::new(
                                    "The previous attempt was cancelled after no progress for 5 minutes. Continue the previous user request from the existing conversation and completed tool results. Check the current state before repeating any operation; do not repeat completed changes or external actions.".to_owned()
                                ))],
                            ),
                        }))?;
                        self.requests.insert(
                            id,
                            (
                                Instant::now() + CONTROL_TIMEOUT,
                                Request::Prompt(session.clone()),
                            ),
                        );
                        turn.cancel_deadline = None;
                        turn.last_activity = Instant::now();
                        turn.timed_out = false;
                        turn.retried = true;
                        turn.message = None;
                        for item in turn.tools.values_mut() {
                            if !matches!(item.status.as_str(), "completed" | "failed") {
                                item.status = "failed".into();
                                events.push(Event::Item(turn.key.clone(), item.clone(), true));
                            }
                        }
                        events.push(Event::Item(
                            turn.key.clone(),
                            make_item(
                                "timeout-recovery".into(),
                                ItemKind::Commentary,
                                "ACP cancellation confirmed; continuing the request (automatic retry 1/1).".into(),
                            ),
                            true,
                        ));
                        self.turns.insert(session, turn);
                        return Ok(());
                    }
                    status = TurnStatus::Failed;
                }
                if status == TurnStatus::Failed {
                    let message = if retry_exhausted && error.is_none() {
                        "ACP request timed out again after one automatic retry."
                    } else {
                        value["error"]["message"]
                            .as_str()
                            .or_else(|| result["stopReason"].as_str())
                            .unwrap_or("Invalid ACP prompt response")
                    };
                    events.push(Event::Item(
                        turn.key.clone(),
                        make_item(
                            "turn-error".into(),
                            ItemKind::Error,
                            prefix(message, MAX_TEXT).into(),
                        ),
                        true,
                    ));
                }
                events.push(Event::TurnEnded(turn.key, status));
                if error == Some(ACP_AUTH_REQUIRED) {
                    events.push(Event::Ready {
                        login_required: true,
                    });
                }
            }
        }
        Ok(())
    }

    fn expire_impl(&mut self, events: &mut Vec<Event>) -> Result<(), Failure> {
        let now = Instant::now();
        if (!self.ready && now >= self.initialize_by)
            || self
                .turns
                .values()
                .any(|turn| turn.cancel_deadline.is_some_and(|deadline| now >= deadline))
        {
            return Err(Failure::Timeout);
        }
        let mut stalled = Vec::new();
        for (session, turn) in &mut self.turns {
            // Time spent waiting for a user decision is not provider inactivity.
            let waiting = self.approvals.values().any(|p| p.session == *session)
                || self.elicitations.values().any(|p| p.session == *session);
            if waiting {
                turn.last_activity = now;
            } else if turn.cancel_deadline.is_none()
                && now.saturating_duration_since(turn.last_activity) >= TURN_IDLE_TIMEOUT
            {
                stalled.push(session.clone());
            }
        }
        for session in stalled {
            self.write(json!({"jsonrpc":"2.0","method":"session/cancel","params":CancelNotification::new(session.clone())}))?;
            let turn = self.turns.get_mut(&session).expect("stalled turn");
            turn.cancel_deadline = Some(now + CONTROL_TIMEOUT);
            turn.timed_out = true;
            events.push(Event::Item(
                turn.key.clone(),
                make_item(
                    "timeout-recovery".into(),
                    ItemKind::Commentary,
                    "No ACP progress for 5 minutes; cancelling the stalled request.".into(),
                ),
                true,
            ));
        }
        self.requests.retain(|&id, (deadline, request)| {
            let expired = !matches!(request, Request::Prompt(_)) && now >= *deadline;
            if expired {
                self.request_roots.remove(&id);
                events.push(Event::RequestFailed(id, Failure::Timeout));
            }
            !expired
        });
        self.loading
            .retain(|_, loading| self.requests.contains_key(&loading.request_id));
        if !self.requests.values().any(|(_, req)| {
            matches!(
                req,
                Request::Session | Request::Resume(_) | Request::Load(_)
            )
        }) {
            self.pending_updates.clear();
        }
        let expired: Vec<_> = self
            .approvals
            .iter()
            .filter_map(|(&id, pending)| (now >= pending.deadline).then_some(id))
            .collect();
        for id in expired {
            let pending = self.approvals.remove(&id).expect("pending approval");
            self.permission_response(&pending.wire_id, json!({"outcome":"cancelled"}))?;
            events.push(Event::ApprovalExpired(id));
        }
        let expired: Vec<_> = self
            .elicitations
            .iter()
            .filter_map(|(&id, pending)| (now >= pending.deadline).then_some(id))
            .collect();
        for id in expired {
            let pending = self.elicitations.remove(&id).expect("pending elicitation");
            self.elicitation_response(&pending.wire_id, json!({"action": "cancel"}))?;
            events.push(Event::ElicitationExpired(id));
        }
        Ok(())
    }
}

mod helpers;
use helpers::*;

#[cfg(test)]
#[path = "acp_tests.rs"]
mod tests;
