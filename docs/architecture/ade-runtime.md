# Winc ADE Runtime Architecture

This document defines the headless runtime contract for `winc-ade-runtime`
and its shell wiring in `winc-ade-app` (Phase 1–6).

## Boundary and ownership

- `winc-ade-runtime` is strictly UI-independent (no `winit`, `cpui-render`,
  `winc-app`, or `winc-theme` dependencies).
- All Phase 1 changes live inside `ade`-owned paths (`crates/winc-ade-runtime/`,
  `crates/winc-ade-app/`, and `docs/architecture/ade-runtime.md`) so
  `cargo xtask boundary --scope ade --strict` passes without adapter or
  cross-crate changes.
- Classic `winc` continues to use `state.json`. ADE persists separately in
  `ade-state.json` in the same directory (`ade_state_path()`).

## Transport and daemon seam

`RuntimeClient` delegates to a boxed `RuntimeTransport`:

- `send(RuntimeCommand) -> Result<(), RuntimeError>`
- `drain_events() -> Vec<RuntimeEvent>`
- `snapshot() -> RuntimeSnapshot`
- `shutdown()`

Phase 1 runs `InProcessTransport` on a single coordinator thread (`winc-ade-runtime`).
The same trait and command/event/snapshot types provide the seam for a future
out-of-process daemon (`winc-aded`).

When state changes or events arrive, the coordinator thread updates the shared
`RuntimeSnapshot`, pushes `RuntimeEvent` values, and invokes the caller-provided
wake callback (`ShellWake::wake` in `winc-ade-app`).

## Multi-session routing and ID isolation

- Each live session owns its own `AgentProvider` connection, constructed inside
  the coordinator thread via `ProviderFactory` (`DefaultProviderFactory` delegates
  to `winc_agent::Backend::connect_with_path`).
- Provider-local approval and elicitation IDs can collide across concurrent
  sessions. The coordinator allocates globally unique `u64` handles and maps them
  to `(session_id, provider_id)` for routing responses back to the right
  provider.
- On restart, persisted sessions are loaded with `SessionStatus::Idle` and live
  request handles cleared because provider processes do not survive exit.

## Daemon & IPC (`winc-aded`, Phase 6)

- Zero new workspace dependencies: `codec.rs` encodes/decodes `RuntimeCommand`,
  `RuntimeEvent`, and `RuntimeSnapshot` as single-line bounded NDJSON frames
  (`MAX_IPC_FRAME = 4 MiB`) using `winc_config::Json`.
- `ipc.rs` implements `DaemonServer` (single writer of `ade-state.json` bound
  to `127.0.0.1:0`, advertising `{ version, port, token, pid }` atomically in
  `winc-aded.json` with `0o600` permissions on Unix and constant-time token
  verification) and `IpcTransport` (implements `RuntimeTransport`; normal
  `shutdown()` / `Drop` detaches cleanly without stopping the daemon, while
  `shutdown_daemon()` stops it gracefully and cleans up `winc-aded.json`).
- Standalone binary: `crates/winc-ade-runtime/src/bin/winc-aded.rs` accepts
  optional `--state <path>` and `--discovery <path>`.
- With discovery enabled, `DaemonServer` holds an exclusive standard-library
  file lock on the sibling `.lock` file before reading discovery and through
  runtime shutdown and discovery cleanup. The lock file stays on disk; only its
  open handle owns the lock. Contenders fail before touching discovery, even if
  its version or contents have become invalid. Legacy unlocked endpoints must
  answer a bounded token-authenticated Hello/Welcome probe to block takeover;
  an unrelated TCP listener does not count as an ADE daemon. Cleanup checks PID,
  token and port together.
- GUI opt-in: setting `WINC_ADE_DAEMON=1` lets `WincAdeShell::new` connect via
  `RuntimeClient::connect_daemon`, falling back seamlessly to
  `InProcessTransport` when no daemon is running.

## Persistence (`ade-state.json`)

- Zero new workspace dependencies: encodes and decodes using `winc_config::Json`.
- Atomic writes write to a sibling temp file, call `sync_all`, and rename into
  place.
- Schema version is stored in `version` (`STATE_SCHEMA_VERSION = 1`).
- Persists `projects`, `visibleWorktrees`, `ui` (`selectedProject`,
  `selectedWorktree`, `navRatio`, `rightRatio`, `diffOpen`), `agentTabs`
  (real `winc-agent` tab `sessionId`, `backend`, `worktree`, `title`, `active`,
  `order`), `bots` (`BotRecord` list with optional `workspaceDir`, default
  `backend`, `systemPrompt`, `memoryEnabled`, and nested sub-sessions), `sessions`,
  `activeSession`, and `inbox`.
- `InProcessTransport::start` waits on a one-shot readiness channel until the
  initial snapshot is loaded and published so the first UI frame restores saved
  state synchronously.
- Schedule starts save the cursor, Running history and session before publishing
  the run or connecting a provider. A failed save rolls back these changes and
  leaves a scheduled slot eligible for retry. Terminal history, cursor, session
  result and Inbox are saved together before terminal run events are published;
  failed terminal saves retain their outcome in memory for later persistence
  retries. Ordinary save failures keep the runtime dirty. A restart closes saved
  Running sessions through the same terminal path as failed/interrupted, adding
  one TurnFailed Inbox item per run. Closing a session clears its Inbox after
  closing its active schedule run. Both polling and manual execution use the
  same definition-cache update path and notify `SchedulesChanged` on changes;
  manual execution preserves an existing scheduled slot.

## Inbox lifecycle

`InboxItem` persists four event categories:

- `ApprovalPending` (linked by global `request_id`)
- `ElicitationPending` (linked by global `request_id`)
- `TurnCompleted`
- `TurnFailed`

States are `Unread`, `Read`, and `Archived`. Answering, resolving, or expiring an
approval/elicitation automatically removes the matching pending inbox item and
updates the session status.

## Worktrees and read-only diff review

- The runtime checks the modification time of each listed repository's
  shared Git `worktrees/` directory every two seconds. A change triggers
  a fresh Git listing and a `WorktreesUpdated` event when the list differs.
  ADE reconciles visible paths only after a successful listing, saves their
  remaining order, and falls back to the main worktree if the selected one
  disappeared. A leftover working directory does not keep a removed card alive.

- Reuses `winc_editor::git` for `worktrees`, `worktree_dir`, `check_worktree`,
  `copy_ignored`, and `worktree_diff_files`.
- Wraps `git worktree add`, `git worktree remove`, and single-file read-only
  `git diff --no-color --no-ext-diff` inside `winc-ade-runtime::worktree` to
  avoid cross-crate edits.
- Single-file diff patches are bounded by `MAX_DIFF_BYTES` (512 KiB) and
  truncated on UTF-8 character boundaries with `truncated = true`.

## Deferred / optional future work

Phase 0–6 are complete and form a self-contained desktop build. The following
items are intentionally deferred until a concrete daily-use need arises:

- Auto-spawning `winc-aded` by default and moving the mounted `winc-agent`
  backend pool out of the GUI process (today `winc-aded` stays opt-in via
  `WINC_ADE_DAEMON=1`, while classic `winc-agent` chats run in-process).
- Migrating loopback TCP IPC to Windows Named Pipe / Unix Domain Socket.
- Inline diff comments and `TurnCheckpoint` rollback (native hunk-level
  accept/revert is already reused via `DiffView`, and Bot Home + built-in
  pure-Rust memory lives in `winc-ade-runtime::bot_home`).

## Bot Home & built-in memory (`bot_home.rs`)

- Each Bot owns an isolated home directory (`<ade_state_dir>/ade-bots/<id>/`),
  strictly separated from any optional external `BotRecord::workspace_dir` so
  managed files are never written into a user's Git repository.
- Managed files (idempotently synced on content drift): `bot.json`, `AGENTS.md`,
  `CLAUDE.md` (`@AGENTS.md`), and `.agents/skills` / `.claude/skills` links
  pointing to `skills/` (Windows Directory Junction / Unix symlink).
- User/Bot-owned assets (created once when missing, never overwritten):
  `SOUL.md`, `MEMORY.md`, `memory/` (`memory/<topic>.md`), and `skills/`.
- Pure-Rust memory engine replaces the removed legacy `personal-harness` CLI
  integration: plain Markdown is the single source of truth, with fail-closed
  secret filtering (`check_text_sensitive`), keyword/CJK-bigram + recency
  scoring, deduplication, and strict token-budget truncation
  (`recall_bot_memory`, `append_bot_memory`, `forget_bot_memory`,
  `build_bot_context`).
- Full design rationale, lifecycle rules, and Orca pitfalls avoided are
  documented in [docs/architecture/bot-home.md](bot-home.md).

## Bot management CLI & atomic commands

- Both `winc-ade bot` and `winc-aded bot` expose `list`, `get <id>`, `create`,
  and `update <id>` over the existing Bearer-token loopback IPC (`run_bot_cli`).
  Output is JSON on stdout; errors exit non-zero on stderr.
- Mutations use atomic `RuntimeCommand::CreateBot` / `UpdateBot` instead of
  read-modify-write `SaveBots`. The runtime single thread validates IDs and
  `workspace_dir` (no `..` traversal), allocates unique `bot-<n>` IDs, syncs Bot
  Home via `ensure_bot_home`, persists state, publishes the snapshot, and emits
  `RuntimeEvent::BotUpdated(BotRecord)`.
- `UpdateBot` uses tri-state optional fields (`None` unchanged, `Some(None)`
  cleared via `--clear-workspace` / `--clear-avatar` / `--clear-color`, and
  `--clear-prompt` clears `system_prompt`) while preserving `sessions`,
  `created_at`, and untouched fields.
- Managed skill `skills/bot/SKILL.md` is synced automatically so Bots can
  discover and invoke the CLI.
- `winc-ade-app` handles `RuntimeEvent::BotUpdated` and reconciles
  `bot_records` / `bots` / `next_bot_seq` from `snapshot.bots` so CLI changes
  appear immediately in the GUI without stale `SaveBots` overwrites.
- Deletion is intentionally not exposed via CLI. Legacy `SaveBots` remains for
  compatibility.
