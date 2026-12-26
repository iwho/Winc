# Winc ADE Runtime Architecture

This document defines the Phase 1 headless runtime contract for `winc-ade-runtime`
and its shell wiring in `winc-ade-app`.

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

- Reuses `winc_editor::git` for `worktrees`, `worktree_dir`, `check_worktree`,
  `copy_ignored`, and `worktree_diff_files`.
- Wraps `git worktree add`, `git worktree remove`, and single-file read-only
  `git diff --no-color --no-ext-diff` inside `winc-ade-runtime::worktree` to
  avoid cross-crate edits.
- Single-file diff patches are bounded by `MAX_DIFF_BYTES` (512 KiB) and
  truncated on UTF-8 character boundaries with `truncated = true`.

## Deferred to later phases

- Personal Harness (`Recall` / `LearnQueue`) hooks are deferred to Phase 2/3.
- Interactive UI migration is documented in
  `docs/architecture/ade-ui.md` (Phase 2).
- Hunk-level accept/revert, inline diff comments, and `TurnCheckpoint` rollback
  are outside Phase 1.
