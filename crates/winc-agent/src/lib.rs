//! Provider commands and events used by the editor. The client owns the provider process.

mod acp;
mod codex;
mod diff;
mod pool;
mod protocol;

pub use codex::CodexProvider;
pub use codex::cli_present;
pub use protocol::parse_turn_error;
pub use winc_config::PermissionMode;

/// Connects a user-configured custom ACP client (`agent.customAcpClients`).
///
/// # Errors
///
/// Returns an I/O error when the supervisor thread or process cannot be started.
pub fn connect_custom_acp(
    spec: winc_config::CustomAcpClient,
    root: PathBuf,
    standalone: bool,
    resolve_env: impl FnOnce() -> ResolvedEnv + Send + 'static,
    skip_permissions: bool,
    wake: impl Fn() + Send + 'static,
) -> std::io::Result<Box<dyn AgentProvider>> {
    codex::connect_custom_acp(
        spec,
        root,
        standalone,
        Some(Box::new(resolve_env)),
        skip_permissions,
        wake,
    )
}

use std::path::PathBuf;

fn bound_home(root: &std::path::Path, (project, home): (PathBuf, PathBuf)) -> Option<PathBuf> {
    (home.is_absolute()
        && home != root
        && (project == root
            || winc_config::files::canonicalize(&project).is_ok_and(|p| p == root)))
        .then_some(home)
}

/// Agent backend selectable in the editor.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Backend {
    /// `OpenAI` Codex App Server.
    #[default]
    Codex,
    /// Claude Agent SDK through the ACP adapter.
    Claude,
    /// Antigravity CLI in ACP mode.
    Antigravity,
    /// `OpenCode` CLI in ACP mode.
    OpenCode,
}

impl Backend {
    /// All selectable agent backends in default display order.
    pub const ALL: [Self; 4] = [Self::Codex, Self::Antigravity, Self::OpenCode, Self::Claude];

    /// Parses a backend identifier (case-insensitive); accepts `"agy"` for Antigravity.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().as_str() {
            "codex" => Some(Self::Codex),
            "antigravity" | "agy" => Some(Self::Antigravity),
            "opencode" => Some(Self::OpenCode),
            "claude" => Some(Self::Claude),
            _ => None,
        }
    }

    /// Returns all backends ordered according to `order`, ignoring unknown/duplicate entries
    /// and appending any omitted backends in [`Self::ALL`] order.
    #[must_use]
    pub fn ordered(order: &[String]) -> [Self; 4] {
        let mut out = [Self::Codex; 4];
        let mut len = 0;
        for key in order {
            if let Some(backend) = Self::from_key(key)
                && !out[..len].contains(&backend)
            {
                out[len] = backend;
                len += 1;
            }
        }
        for backend in Self::ALL {
            if !out[..len].contains(&backend) {
                out[len] = backend;
                len += 1;
            }
        }
        out
    }

    /// Display name used by the backend picker.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude",
            Self::Antigravity => "Antigravity",
            Self::OpenCode => "OpenCode",
        }
    }

    /// Stable identifier used to persist per-backend preferences.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Antigravity => "antigravity",
            Self::OpenCode => "opencode",
        }
    }

    /// Resolves the Codex executable path, checking configured path, `PATH`, and platform installs.
    pub fn resolve_codex_executable(configured: Option<PathBuf>) -> Option<PathBuf> {
        codex::resolve_codex_executable(configured)
    }

    /// Starts the selected backend on a supervised connection.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the backend process or transport cannot be started.
    pub fn connect(
        self,
        root: PathBuf,
        standalone: bool,
        codex_executable: Option<PathBuf>,
        wake: impl Fn() + Send + 'static,
    ) -> std::io::Result<Box<dyn AgentProvider>> {
        codex::connect(self, root, standalone, codex_executable, None, false, wake)
    }

    /// Starts the selected backend using a `PATH` resolved lazily on the supervisor thread.
    ///
    /// When `skip_permissions` is true on Antigravity, `agy acp` is launched with
    /// `--dangerously-skip-permissions`.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the backend process or transport cannot be started.
    #[allow(clippy::too_many_arguments)]
    pub fn connect_with_path(
        self,
        root: PathBuf,
        standalone: bool,
        codex_executable: Option<PathBuf>,
        resolve_path: impl FnOnce() -> Option<std::ffi::OsString> + Send + 'static,
        skip_permissions: bool,
        wake: impl Fn() + Send + 'static,
    ) -> std::io::Result<Box<dyn AgentProvider>> {
        self.connect_with_env(
            root,
            standalone,
            codex_executable,
            move || ResolvedEnv {
                path: resolve_path(),
                ..ResolvedEnv::default()
            },
            skip_permissions,
            wake,
        )
    }

    /// Starts the selected backend using `PATH` and extra environment variables resolved lazily on
    /// the supervisor thread.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the backend process or transport cannot be started.
    #[allow(clippy::too_many_arguments)]
    pub fn connect_with_env(
        self,
        root: PathBuf,
        standalone: bool,
        codex_executable: Option<PathBuf>,
        resolve_env: impl FnOnce() -> ResolvedEnv + Send + 'static,
        skip_permissions: bool,
        wake: impl Fn() + Send + 'static,
    ) -> std::io::Result<Box<dyn AgentProvider>> {
        codex::connect(
            self,
            root,
            standalone,
            codex_executable,
            Some(Box::new(resolve_env)),
            skip_permissions,
            wake,
        )
    }

    /// 连接到跨工作树共享的常驻后端进程池。
    ///
    /// 按 `(Backend, skip_permissions, executable)` 复用同一个常驻子进程，
    /// 各个工作树的请求级 `cwd` 相互隔离，空闲 30 分钟自动回收，崩溃或配置变更时自动重建。
    ///
    /// # Errors
    ///
    /// 当后台进程池监督线程无法启动时返回 I/O 错误。
    #[allow(clippy::too_many_arguments)]
    pub fn connect_pooled(
        self,
        root: PathBuf,
        codex_executable: Option<PathBuf>,
        resolve_path: impl FnOnce() -> Option<std::ffi::OsString> + Send + 'static,
        skip_permissions: bool,
        wake: impl Fn() + Send + 'static,
    ) -> std::io::Result<Box<dyn AgentProvider>> {
        self.connect_pooled_with_env(
            root,
            codex_executable,
            move || ResolvedEnv {
                path: resolve_path(),
                ..ResolvedEnv::default()
            },
            skip_permissions,
            wake,
        )
    }

    /// 连接到跨工作树共享的常驻后端进程池，并在监督线程惰性注入 `PATH` 与代理等环境变量。
    ///
    /// # Errors
    ///
    /// 当后台进程池监督线程无法启动时返回 I/O 错误。
    #[allow(clippy::too_many_arguments)]
    pub fn connect_pooled_with_env(
        self,
        root: PathBuf,
        codex_executable: Option<PathBuf>,
        resolve_env: impl FnOnce() -> ResolvedEnv + Send + 'static,
        skip_permissions: bool,
        wake: impl Fn() + Send + 'static,
    ) -> std::io::Result<Box<dyn AgentProvider>> {
        pool::connect_pooled(
            self,
            root,
            codex_executable,
            Some(Box::new(resolve_env)),
            skip_permissions,
            wake,
        )
    }
}

/// Subprocess environment lazily resolved before launching an Agent backend.
#[derive(Clone, Debug, Default)]
pub struct ResolvedEnv {
    /// Resolved `PATH` value from the user's login shell.
    pub path: Option<std::ffi::OsString>,
    /// Additional environment variables (such as proxy settings) missing from the GUI process.
    pub vars: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    /// Environment variables that explicitly override inherited values.
    pub override_vars: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    /// Environment variables explicitly removed from the child process.
    pub remove_vars: Vec<std::ffi::OsString>,
}

/// One account quota window.
#[derive(Clone, Debug)]
pub struct RateLimitWindow {
    /// Window duration in minutes.
    pub minutes: u64,
    /// Remaining percentage.
    pub remaining: f64,
    /// Next reset, as Unix seconds.
    pub resets_at: Option<u64>,
}

/// Maximum UTF-8 size of a single prompt, including attached editor context.
pub const MAX_PROMPT: usize = 256 * 1024;

/// Takes at most the requested number of UTF-8 bytes without splitting a character.
pub fn prefix(text: &str, bytes: usize) -> &str {
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// A workspace-scoped connection to an agent. All calls return immediately.
pub trait AgentProvider {
    /// Queues an operation, returning its local correlation ID.
    ///
    /// # Errors
    /// The connection is closed, its queue is full, or the input is invalid.
    fn submit(&mut self, command: Command) -> Result<u64, SubmitError>;

    /// Takes one batch of queued events in protocol order.
    fn drain(&mut self) -> Vec<Event>;
}

/// A command rejected before it was queued.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmitError {
    /// The connection no longer accepts commands.
    Disconnected,
    /// There are too many commands in flight.
    Busy,
    /// The prompt is too large.
    PromptTooLarge,
}

/// Agent operations supported by Winc.
#[derive(Debug)]
pub enum Command {
    /// Read account usage limits.
    RateLimits,
    /// Create a session in the project's root.
    NewSession,
    /// Create a Bot session with an additional Home directory scoped to its project.
    NewBotSession(PathBuf, PathBuf),
    /// Start an ephemeral session with a read-only sandbox.
    NewReadOnlySession,
    /// Load a saved session and its recent turns.
    Resume(String),
    /// Load the next (older) page of turns in a resumed session.
    Older {
        /// Loaded session ID.
        session: String,
        /// Cursor provided by the App Server.
        cursor: String,
    },
    /// List historical sessions scoped to the project, with an optional page cursor.
    History(Option<String>),
    /// Discover models and supported reasoning efforts, with an optional page cursor.
    Models(Option<String>),
    /// Discover available skills for the current workspace (Codex).
    Skills,
    /// Start a turn in a loaded session.
    Send {
        /// Loaded session ID.
        session: String,
        /// User prompt with optional editor context.
        text: String,
        /// Optional non-authoritative background memory context injected separately from `text`.
        context: Option<String>,
        /// Trusted (primary workspace, additional writable directory) for this turn.
        workspace_binding: Option<(PathBuf, PathBuf)>,
        /// Optional attached images, encoded as PNG.
        images: Vec<std::sync::Arc<[u8]>>,
        /// Model ID from discovery.
        model: Option<String>,
        /// Reasoning effort from the selected model.
        effort: Option<String>,
        /// Permissions for this turn.
        permissions: PermissionMode,
        /// Request a read-only planning turn without modifying files.
        plan_mode: bool,
    },
    /// Add guidance to the identified active turn.
    Steer {
        /// Active turn precondition.
        turn: TurnKey,
        /// Guidance and optional editor context.
        text: String,
        /// Optional attached images, encoded as PNG.
        images: Vec<std::sync::Arc<[u8]>>,
    },
    /// Compact the loaded session's context window.
    Compact(String),
    /// Rename a historical or active session.
    RenameSession {
        /// Session ID.
        session: String,
        /// New display title.
        title: String,
    },
    /// Archive a session so it is removed from active history.
    ArchiveSession(String),
    /// Fork a session into a new branch.
    ForkSession(String),
    /// Start an inline code review turn for the loaded session.
    Review {
        /// Loaded session ID.
        session: String,
        /// Target scope for the review.
        target: ReviewTarget,
    },
    /// Interrupt a specific session's active turn.
    Stop(TurnKey),
    /// Answer one pending approval.
    Approve {
        /// Local handle to the server request.
        approval: u64,
        /// Explicit user decision.
        decision: ApprovalDecision,
    },
    /// Set a session-scoped execution/permission mode.
    SetMode {
        /// Loaded session ID.
        session: String,
        /// Mode ID advertised by the provider.
        mode: String,
    },
    /// Set a session-scoped model ID.
    SetModel {
        /// Loaded session ID.
        session: String,
        /// Model ID advertised by the provider.
        model: String,
    },
    /// Set a session-scoped reasoning effort / thinking level.
    SetEffort {
        /// Loaded session ID.
        session: String,
        /// Reasoning effort value advertised by the provider.
        effort: String,
    },
    /// Answer one pending structured question / elicitation prompt.
    AnswerElicitation {
        /// Local handle to the server request.
        elicitation: u64,
        /// Explicit user response.
        response: ElicitationResponse,
    },
}

/// Target scope for `review/start`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewTarget {
    /// Review uncommitted working tree changes.
    UncommittedChanges,
    /// Review changes relative to a base branch.
    BaseBranch(String),
    /// Review using custom instructions.
    Custom(String),
}

/// Optional operations advertised by the connected backend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// Compact the active session's context window.
    pub compact: bool,
    /// Fork a session into a new branch.
    pub fork: bool,
    /// Rename a session.
    pub rename: bool,
    /// Archive/hide a session from history.
    pub archive: bool,
    /// Run a native inline code review turn.
    pub review: bool,
    /// Native plan-mode toggle on turns.
    pub plan_mode: bool,
}

/// A session execution or permission mode advertised by the provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModeOption {
    /// Mode identifier passed back to the provider.
    pub id: String,
    /// Human-readable mode label.
    pub name: String,
    /// Short description of the mode's behavior.
    pub description: String,
}

/// A slash command or skill advertised by the provider for a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlashCommand {
    /// Command name without the leading `/`.
    pub name: String,
    /// Human-readable description shown in completion menus.
    pub description: String,
    /// Optional argument hint when the command accepts input.
    pub input_hint: Option<String>,
}

/// One selectable option in a structured prompt field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElicitationOption {
    /// Wire value returned when this option is chosen.
    pub value: String,
    /// Human-readable label shown to the user.
    pub label: String,
    /// Optional description shown beneath the label.
    pub description: String,
}

/// Input control type for one field in an elicitation form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ElicitationFieldKind {
    /// Choose one option from the list.
    SingleSelect(Vec<ElicitationOption>),
    /// Choose zero or more options from the list.
    MultiSelect(Vec<ElicitationOption>),
    /// True/false toggle.
    Boolean,
    /// Free-form text input.
    Text,
    /// Numeric input.
    Number {
        /// Whether only whole integers are accepted.
        integer: bool,
    },
}

/// One field in an agent-initiated structured question form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElicitationField {
    /// Property key in the response object.
    pub name: String,
    /// Human-readable question or field title.
    pub title: String,
    /// Optional helper description.
    pub description: String,
    /// Whether this field is required by the schema.
    pub required: bool,
    /// Control type and options.
    pub kind: ElicitationFieldKind,
    /// Optional default text value.
    pub default_text: Option<String>,
    /// Optional default selected option values.
    pub default_values: Vec<String>,
    /// Optional default boolean value.
    pub default_bool: Option<bool>,
}

/// A structured question or selection prompt awaiting user input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Elicitation {
    /// Local handle for answering the request.
    pub id: u64,
    /// Session that originated this request.
    pub session: String,
    /// Prompt heading or explanation from the agent.
    pub message: String,
    /// Ordered form fields to display.
    pub fields: Vec<ElicitationField>,
}

/// One field value submitted in response to an elicitation form.
#[derive(Clone, Debug, PartialEq)]
pub enum ElicitationValue {
    /// Text or single-select value.
    String(String),
    /// Multi-select values.
    Strings(Vec<String>),
    /// Boolean value.
    Bool(bool),
    /// Integer value.
    Integer(i64),
    /// Floating-point number value.
    Number(f64),
}

/// User response to a pending elicitation request.
#[derive(Clone, Debug, PartialEq)]
pub enum ElicitationResponse {
    /// Accept the prompt with field values.
    Accept(Vec<(String, ElicitationValue)>),
    /// Decline the prompt without cancelling the whole turn.
    Decline,
    /// Cancel/dismiss the prompt.
    Cancel,
}

/// Agent session metadata.
#[derive(Clone, Debug)]
pub struct Session {
    /// Provider identifier.
    pub id: String,
    /// Project the session belongs to.
    pub cwd: PathBuf,
    /// Session name or preview.
    pub title: String,
    /// Model stored with the session, when available.
    pub model: Option<String>,
    /// Reasoning effort stored with the session, when available.
    pub effort: Option<String>,
    /// Last updated timestamp in UTC Unix epoch seconds, when reported by the provider.
    pub updated_at: Option<i64>,
}

/// A model advertised by the provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    /// Identifier passed to a turn.
    pub id: String,
    /// Model name shown to users.
    pub name: String,
    /// Selectable reasoning efforts.
    pub efforts: Vec<String>,
    /// Default effort, if advertised.
    pub default_effort: Option<String>,
    /// Whether this is the provider's default model.
    pub is_default: bool,
}

/// A turn is identified by both IDs.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TurnKey {
    /// Session ID.
    pub session: String,
    /// Turn ID.
    pub turn: String,
}

/// Current or final turn state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnStatus {
    /// The turn is in progress.
    Running,
    /// The turn completed.
    Completed,
    /// The turn was interrupted.
    Interrupted,
    /// The turn failed.
    Failed,
}

/// The turn and its persisted items.
#[derive(Debug)]
pub struct Turn {
    /// Turn identity.
    pub key: TurnKey,
    /// Turn state.
    pub status: TurnStatus,
    /// Items included in the response, in conversation order.
    pub items: Vec<Item>,
}

/// A message or operation reported by the provider.
#[derive(Clone, Debug)]
pub struct Item {
    /// Stable item ID within the turn.
    pub id: String,
    /// Kind of item.
    pub kind: ItemKind,
    /// Message, command, or tool name.
    pub text: String,
    /// Captured tool output, bounded in size.
    pub output: String,
    /// Operation status reported by the provider.
    pub status: String,
    /// Paths explicitly reported by a file-change item.
    pub files: Vec<PathBuf>,
    /// Complete line counts from the agent's patch, in file order.
    pub file_stats: Vec<Option<LineChanges>>,
    /// Working directory reported for a command execution.
    pub cwd: Option<PathBuf>,
    /// Process exit code reported when a command completes.
    pub exit_code: Option<i32>,
    /// Execution duration in milliseconds reported by the provider.
    pub duration_ms: Option<u64>,
}

/// Counts for one agent-reported patch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineChanges {
    /// Added lines.
    pub added: usize,
    /// Removed lines.
    pub removed: usize,
}

/// Message or tool-card presentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    /// A user message.
    User,
    /// An agent message.
    Message,
    /// An interim agent message.
    Commentary,
    /// A shell command.
    Command,
    /// A command reported as reading files.
    Read,
    /// A command reported as searching or listing files.
    Search,
    /// A test command recognized from its executable and arguments.
    Test,
    /// A sub-agent operation.
    Subagent,
    /// Current plan and step status.
    Plan,
    /// Context window compaction marker.
    Compaction,
    /// A turn failure reported by the server.
    Error,
    /// A file change.
    FileChange,
    /// A provider tool call.
    Tool,
}

/// Structured fields for a command approval request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandApproval {
    /// Command line requested for execution.
    pub command: Option<String>,
    /// Execution category reported by the server.
    pub kind: Option<String>,
    /// Working directory requested for execution.
    pub cwd: Option<String>,
    /// Provider explanation or reason for the command.
    pub reason: Option<String>,
    /// Formatted network access request summary, if any.
    pub network: Option<String>,
    /// Formatted additional permissions summary, if any.
    pub permissions: Option<String>,
}

/// An operation requiring explicit user review.
#[derive(Debug)]
pub struct Approval {
    /// Local handle.
    pub id: u64,
    /// Turn that requested the operation.
    pub turn: TurnKey,
    /// Associated item ID.
    pub item: String,
    /// Review category.
    pub kind: ApprovalKind,
    /// Operation details displayed for review.
    pub details: String,
    /// Structured fields when reviewing a command approval.
    pub command: Option<CommandApproval>,
    /// Whether the complete requested operation is available for review.
    pub reviewable: bool,
    /// Decisions supported by the server for this request.
    pub decisions: Vec<ApprovalDecision>,
}

/// Interactive Codex approval decisions handled by Winc.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalDecision {
    /// Approve the displayed operation.
    Accept,
    /// Approve with session scope.
    AcceptForSession,
    /// Reject while allowing the turn to continue.
    Decline,
    /// Reject and interrupt the turn.
    Cancel,
}

impl ApprovalDecision {
    pub(crate) fn wire(self) -> &'static str {
        match self {
            Self::Accept => "accept",
            Self::AcceptForSession => "acceptForSession",
            Self::Decline => "decline",
            Self::Cancel => "cancel",
        }
    }

    pub(crate) fn grants(self) -> bool {
        matches!(self, Self::Accept | Self::AcceptForSession)
    }
}

/// Approval categories supported by the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalKind {
    /// Execute a command or send input to a running command.
    Command,
    /// Write files.
    Files,
    /// Grant additional permissions for the turn.
    Permissions,
}

/// Target of a streamed text update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeltaKind {
    /// Markdown message body.
    Message,
    /// Markdown body of an interim message.
    Commentary,
    /// Proposed plan text.
    Plan,
    /// Tool output.
    Output,
}

/// Connection failures with safe diagnostics. Raw server error bodies stay out of logs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The executable could not be found.
    ExecutableNotFound,
    /// Unable to start the executable or a transport thread.
    Start,
    /// The workspace must be an existing directory with a UTF-8 path.
    Workspace,
    /// The server closed its connection.
    Exited,
    /// Malformed or excessively large protocol data.
    Protocol,
    /// The request expired.
    Timeout,
    /// The server rejected an operation, with a JSON-RPC error code.
    Rejected(i64),
}

impl Failure {
    /// Converts this connection or request failure into a structured reason.
    pub const fn reason(&self) -> FailureReason {
        match self {
            Self::ExecutableNotFound => FailureReason::ExecutableNotFound,
            Self::Rejected(code) => FailureReason::Rejected(*code),
            Self::Start | Self::Workspace | Self::Exited | Self::Protocol | Self::Timeout => {
                FailureReason::Other
            }
        }
    }
}

/// Structured, UI-independent failure reason safe for display and logging.
///
/// Raw server error bodies and credentials are never stored in this type; only known
/// categories, numeric error codes, and bounded safe retry-time hints are retained.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FailureReason {
    /// Account or API usage/rate limit was exceeded.
    QuotaExceeded {
        /// Optional bounded retry-after hint (for example `"4:09 AM"` or an ISO timestamp).
        retry_at: Option<String>,
    },
    /// Authentication is required or current credentials are invalid/expired.
    AuthRequired,
    /// The backend executable could not be found.
    ExecutableNotFound,
    /// The server rejected an operation with a numeric error code.
    Rejected(i64),
    /// An unclassified failure occurred.
    Other,
}

impl FailureReason {
    /// Returns the stable machine-readable key for this failure reason.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::QuotaExceeded { .. } => "quota_exceeded",
            Self::AuthRequired => "auth_required",
            Self::ExecutableNotFound => "executable_not_found",
            Self::Rejected(_) => "rejected",
            Self::Other => "failed",
        }
    }

    /// Classifies a Codex `turn.error` JSON payload into a safe [`FailureReason`].
    pub fn from_codex_error(error: &serde_json::Value) -> Self {
        protocol::parse_turn_error(error)
    }
}

/// Events delivered in wire order, with adjacent text deltas batched.
#[derive(Debug)]
pub enum Event {
    /// Account quota windows, as advertised by Codex.
    RateLimits(Vec<RateLimitWindow>),
    /// Whether the backend accepts images in prompts.
    ImageInput(bool),
    /// Optional operations supported by the connected backend.
    Capabilities(Capabilities),
    /// The handshake completed and the account was checked.
    Ready {
        /// Whether Codex requires authentication and has no active account.
        login_required: bool,
    },
    /// The process or connection ended.
    Disconnected(Failure),
    /// An operation failed and may be retried by the caller.
    RequestFailed(u64, Failure),
    /// Response to a new or resumed session.
    SessionOpened(u64, Session, Vec<Turn>, Option<String>),
    /// Older turns were omitted while replaying a long session history.
    SessionHistoryTrimmed {
        /// Session identifier.
        session: String,
        /// Number of most recent turns retained in memory.
        kept_turns: usize,
        /// Number of older turns dropped during replay.
        trimmed_turns: usize,
    },
    /// Older turns in chronological order and their next cursor.
    Older(u64, String, Vec<Turn>, Option<String>),
    /// Response to a historical session listing.
    History(u64, Vec<Session>, Option<String>),
    /// Response to a model listing.
    Models(u64, Vec<Model>, Option<String>),
    /// Response to a Codex skills listing.
    Skills(u64, Vec<SlashCommand>),
    /// A turn started, with a correlation ID for client-initiated sends when available.
    TurnStarted(Option<u64>, TurnKey),
    /// A turn reached a final state.
    TurnEnded(TurnKey, TurnStatus),
    /// A message or tool operation started or completed.
    Item(TurnKey, Item, bool),
    /// Text deltas batched by item and turn.
    Delta(TurnKey, String, DeltaKind, String),
    /// A file-change item published a patch and paths before completion.
    Files(TurnKey, String, Vec<PathBuf>, String),
    /// A request is waiting for a user decision.
    Approval(Approval),
    /// Approval waited past the local review deadline.
    ApprovalExpired(u64),
    /// A loaded session has a new title.
    SessionTitle(String, Option<String>),
    /// A session was archived and should be removed from history.
    SessionArchived(String),
    /// An approval is no longer waiting for a decision.
    ApprovalResolved(u64),
    /// Guidance accepted for the active turn.
    Steered(u64, String),
    /// Successfully accepted an acknowledgement-only operation.
    Acknowledged(u64),
    /// Cumulative and most recent turn total token counts.
    Tokens(TurnKey, u64, u64, Option<u64>),
    /// Account plan or tier label reported by the provider.
    AccountTier(Option<String>),
    /// Cumulative session cost reported by the provider.
    SessionCost(String, f64, String),
    /// Session-scoped execution/permission modes and active mode ID.
    SessionModes(String, Vec<ModeOption>, Option<String>),
    /// Session-scoped slash commands and skills advertised by the provider.
    SessionCommands(String, Vec<SlashCommand>),
    /// Session-scoped model catalog and active model/effort selection.
    SessionModels {
        /// Session ID.
        session: String,
        /// Available models.
        models: Vec<Model>,
        /// Active model ID.
        current_model: Option<String>,
        /// Active reasoning effort / thinking level.
        current_effort: Option<String>,
    },
    /// A structured question/selection prompt is waiting for user input.
    Elicitation(Elicitation),
    /// A pending elicitation was resolved.
    ElicitationResolved(u64),
    /// A pending elicitation expired past the local deadline.
    ElicitationExpired(u64),
}

/// Parses a provider timestamp (`updatedAt` / `createdAt`) into UTC Unix epoch seconds.
///
/// Accepts Unix timestamps (seconds or milliseconds) as JSON numbers/numeric strings, or
/// ISO-8601 / RFC3339 strings (`YYYY-MM-DDTHH:MM:SS[.fff](Z|±HH:MM)`).
pub(crate) fn parse_timestamp_secs(value: &serde_json::Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return Some(normalize_epoch_secs(n));
    }
    if let Some(n) = value.as_u64() {
        return i64::try_from(n).ok().map(normalize_epoch_secs);
    }
    if let Some(n) = value.as_f64().filter(|n| n.is_finite()) {
        return Some(normalize_epoch_secs(n as i64));
    }
    let text = value.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(n) = text.parse::<i64>() {
        return Some(normalize_epoch_secs(n));
    }
    parse_rfc3339_secs(text)
}

fn normalize_epoch_secs(raw: i64) -> i64 {
    if raw.abs() >= 1_000_000_000_000 {
        raw / 1_000
    } else {
        raw
    }
}

fn parse_rfc3339_secs(input: &str) -> Option<i64> {
    let bytes = input.as_bytes();
    if bytes.len() < 19
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    if !matches!(bytes[10], b'T' | b't' | b' ') {
        return None;
    }
    let year: i64 = input.get(0..4)?.parse().ok()?;
    let month: u32 = input.get(5..7)?.parse().ok()?;
    let day: u32 = input.get(8..10)?.parse().ok()?;
    let hour: i64 = input.get(11..13)?.parse().ok()?;
    let min: i64 = input.get(14..16)?.parse().ok()?;
    let sec: i64 = input.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    let mut rest = &input[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        rest = &after_dot[digits..];
    }
    let tz_offset: i64 = if rest.is_empty() || rest.eq_ignore_ascii_case("Z") {
        0
    } else {
        let sign_rest = rest.strip_prefix('+').or_else(|| rest.strip_prefix('-'))?;
        let sign = if rest.starts_with('-') { -1 } else { 1 };
        let (hh, mm) = if sign_rest.len() >= 5 && sign_rest.as_bytes()[2] == b':' {
            (
                sign_rest.get(0..2)?.parse::<i64>().ok()?,
                sign_rest.get(3..5)?.parse::<i64>().ok()?,
            )
        } else if sign_rest.len() >= 4 {
            (
                sign_rest.get(0..2)?.parse::<i64>().ok()?,
                sign_rest.get(2..4)?.parse::<i64>().ok()?,
            )
        } else {
            return None;
        };
        sign * (hh * 3600 + mm * 60)
    };
    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3600 + min * 60 + sec - tz_offset)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod timestamp_tests {
    use super::parse_timestamp_secs;
    use serde_json::json;

    #[test]
    fn parses_unix_and_rfc3339_timestamps() {
        assert_eq!(
            parse_timestamp_secs(&json!(1_700_000_000)),
            Some(1_700_000_000)
        );
        assert_eq!(
            parse_timestamp_secs(&json!(1_700_000_000_123_i64)),
            Some(1_700_000_000)
        );
        assert_eq!(
            parse_timestamp_secs(&json!("1970-01-01T00:00:00Z")),
            Some(0)
        );
        assert_eq!(
            parse_timestamp_secs(&json!("2026-11-28T08:03:43.456Z")),
            parse_timestamp_secs(&json!("2026-11-28T16:03:43+08:00"))
        );
        assert!(
            parse_timestamp_secs(&json!("2026-11-28T08:03:43Z"))
                > parse_timestamp_secs(&json!("2026-11-28T04:58:15Z"))
        );
    }

    #[test]
    fn backend_default_and_custom_order() {
        use super::Backend;

        assert_eq!(
            Backend::ALL,
            [
                Backend::Codex,
                Backend::Antigravity,
                Backend::OpenCode,
                Backend::Claude,
            ]
        );
        assert_eq!(Backend::ordered(&[]), Backend::ALL);
        assert_eq!(
            Backend::ordered(&[
                "claude".to_owned(),
                "agy".to_owned(),
                "unknown".to_owned(),
                "CLAUDE".to_owned(),
            ]),
            [
                Backend::Claude,
                Backend::Antigravity,
                Backend::Codex,
                Backend::OpenCode,
            ]
        );
    }
}
