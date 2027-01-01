# Krabo UI Architecture (Phase 2–6)

This document describes the interactive desktop shell implemented in
`winc-ade-app`, the `krabo` executable packaging (`crates/winc-ade`), and the adapter/agent
extensions in `winc-app` and `winc-agent`.

## Strategy and boundary

- `winc-ade-app` hosts an Orca-style floating-island desktop shell (`nav`,
  `main`, and split right-pane `review` / `tools`) plus a `26px` bottom status
  bar, mounting the real native `winc-agent` panel in `main`, classic Winc's
  editor/diff/preview in `review`, and classic Winc's sidebar (`Files` /
  `Search` / `Git`) in `tools`.
- Default column ratios are **`15% : 70% : 15%`** (`DEFAULT_NAV_RATIO = 0.15`,
  `DEFAULT_RIGHT_RATIO = 0.15`, `DIFF_MIN_WIDTH = 280px`), adapting smoothly
  until the user drags a divider and persists `navRatio` / `rightRatio` in
  `ade-state.json`.
- Reusable stateless primitives and official client SVG icons are exported
  through `crates/winc-app/src/ui_kit.rs` (`TextField`, `FieldView`, `Unit`,
  `draw_winc_button`, `draw_winc_surface`, `draw_client_icon`, and `icons`
  including `spinner` / `spin_turn`).
- Thin `winc-app` adapter files remain in `ade_adapter` (`shell.rs`,
  `ui_kit.rs`, `app.rs`, `view.rs`, `app/input/mouse/target.rs`,
  `app/lifecycle/events.rs`, `app/lifecycle/window.rs`).
- ADE-specific session-granularity adaptation of the mounted `winc-agent` panel
  lives under `crates/winc-app/src/app/agent*` and
  `crates/winc-app/src/view/agent*` (gated by `app.shell.is_some()` so classic
  `winc` behavior is unchanged):
  - Collapse, maximize, and worktree switcher buttons are omitted from the
    mounted panel header; the sub-header backend dropdown and history button are
    hidden; worktree selection is owned by the left navigation island.
  - Top tabs operate strictly at session granularity across all backends
    (active + parked), showing each client's official SVG icon and ellipsized
    session title (max width `180px`), followed by a `+` button (client picker:
    `Codex`, `Claude`, `Antigravity`, `OpenCode`) and a history icon button
    (toggling the native `Tab::History` browser).
  - Creating a session or opening a new worktree shows an **instant draft tab**
    (client name without a `(连接中)` suffix) immediately before ACP connects,
    ordered with a global monotonic sequence (`next_global_session_order`).
    Pressing Send before `Ready` / `SessionOpened` queues the draft via
    `send_when_opened` and dispatches it automatically once opened.
  - Connection latency optimizations: `winc-agent/src/codex.rs` merges `jobs`
    and `wire_in` into a single `SupervisorMsg` channel (preserving bounded
    backpressure) and flushes non-`Delta` control events (`Ready`,
    `SessionOpened`) immediately without waiting for the `12ms` delta batch
    window. `Event::Ready` submits `NewSession` / `Resume` (plus `Models`)
    first, deferring `History`, `Skills`, and `RateLimits` until
    `SessionOpened`.
  - Parallel sessions inside the same worktree are unrestricted in ADE mode
    (multi-write warnings and backend-switch blocking are disabled; parked
    backend providers are polled alongside the active backend).
  - Parked worktree providers stay alive for **`30 minutes`**
    (`SHELL_PARKED_PROVIDER_GRACE`) so switching between worktrees is instant
    without reconnecting; `restore_agent_context` assigns `workspace_root` before
    connecting so `connect_agent()` never binds a panel to the previous
    worktree.
  - Cross-worktree shared backend process pool (`crates/winc-agent/src/pool.rs`):
    non-standalone ADE connections call `Backend::connect_pooled`, sharing one
    persistent CLI subprocess per `(Backend, skip_permissions, executable)`.
    Requests isolate `cwd` per worktree via `WireClient::command_in`, events
    and `wire_id`s are routed per handle by `EventRouter`, late attachers
    immediately receive cached handshake events (`ImageInput`, `Capabilities`,
    `AccountTier`, `Ready`), idle pools evict after **`30 minutes`**, and
    crashes or config key changes rebuild cleanly.
  - Cold-start tab prewarm & non-blocking switch: `restore_shell_tabs` connects
    parked backends in parallel via `prewarm_parked_backends`. Once the active
    tab opens, `prewarm_unloaded_tabs` silently resumes up to
    `MAX_INACTIVE_LOADED` (`3`) remaining unloaded tabs ordered by recency
    without stealing focus. Clicking an unloaded or preloading tab never drops
    the click: `Panel::choose` immediately highlights the tab and promotes any
    in-flight preload request (or demotes the prior non-new `opening` request
    into `preload_requests`).
  - Bot Home & first-turn context injection: `winc-ade-app` provisions each
    Bot's isolated home (`ade-bots/<id>/`) via `winc_ade_runtime::ensure_bot_home`
    without polluting external `workspace_dir` repositories. `ShellAgentAction::OpenWorktree`
    and `NewSession` pass the assembled `build_bot_context` payload (`SOUL.md`,
    optional budgeted `MEMORY.md` / `memory/*.md` recall when `memory_enabled`,
    and `skills/` index) via `Command::Send.context` once on the first turn of
    a new session (resumed sessions with history never re-inject). The legacy
    global `personal-harness` CLI integration and status-bar settings chip have
    been removed in favor of Bot-first isolation; the Bot context menu provides
    `打开 Bot 目录`.
  - Native hunk-level diff actions in `Review`: when clicking a modified file
    link from `winc-agent` without an explicit line jump, `finish_agent_link`
    routes changed Git files straight into classic Winc's native `DiffView`
    (prev/next hunk jump, per-hunk stage/unstage, and discard) while preserving
    single-file review and auto-collapse when closed.
  - Conversation body and composer are horizontally centered with
    `agent.contentMaxWidth` (default **`800px`**, range `0..=2400`, `0` =
    unlimited; fluidly fills narrower panes). The top usage/compact bar moves
    to a circular progress ring button left of the composer send area with a
    hover/click popover showing token usage, progress bar, reset times, cost,
    tier, and `Compact`.

## Official client icons

- Official SVGs for `Codex`, `Claude`, `Antigravity`, and `OpenCode` are
  embedded from `crates/winc-app/assets/agent-icons/*.svg` and rasterized at
  device DPI via `winc_preview::svg::load` with a bounded thread-local cache in
  `ui_kit::draw_client_icon`.
- `Codex` and `OpenCode` substitute `currentColor` with the requested icon
  color; `Claude` (`#D97757`) and `Antigravity` (layered wishbone radial
  gradient matching the latest official mark) keep their brand paints.

## Host adapter (`winc-app::shell`)

Phase 2 extends `ShellHost` / `HostContext` / `HostActions` with:

- `ShellFonts`: UI and mono sizes plus baseline metrics from the host theme.
- `ShellClipboard`: lazy `get_text` / `set_text` access used only on copy/paste.
- `ShellAgentSession`: read-only summary of mounted and parked `winc-agent`
  sessions passed to the shell so the left navigation island stays in sync.
- `ShellAgentAction`: `OpenWorktree`, `RestoreTabs`, `OpenSession`,
  `CloseSession`, `NewSession`, `Hide`, and `Blur`. Real open `winc-agent` tabs
  (with provider `sessionId`, `backend`, `worktree`, `title`, `active`, `order`)
  are persisted in `ade-state.json` under `agentTabs`. Bot chats use the same
  thread rows and open/close actions as worktree chats. An optional `botId`
  follows a new session from the pending panel through `SessionOpened`, saved
  tabs and restoration. Ordinary worktree lists exclude owned tabs even when
  several Bots share their working directory. Legacy untagged tabs in a
  dedicated Bot Home inherit its owner. External paths remain unassigned.
  Legacy Bot placeholder IDs are never sent to providers. On restart or first
  visit, `restore_shell_tabs` populates unloaded stubs and auto-resumes the
  active session's transcript via `Command::Resume`.
- Live `TurnEnded(Completed)` events populate `ShellAgentSession.completed_at`.
  ADE tracks the last viewed completion per worktree in memory. Opening a
  worktree acknowledges all its completed threads. Bot chats and restored
  history do not contribute to worktree completion indicators.
- `ShellFileOpenSource` (`Agent`, `Tools`), `ShellHost::on_file_opened`, and
  `ShellHost::on_review_empty`: automatically transitions `RightPaneMode` when
  opening a file/diff, and collapses back to `Tools` when the last open tab is
  closed. In ADE mode, `finish_agent_link` closes other clean open tabs so
  `Review` keeps a single file open at a time (preserving unsaved edits).
- `FrameMeta`: `agent_rect`, `editor_rect`, `tools_rect`, and
  `capturing_pointer` (prevents native islands from stealing pointer events
  during divider drags).
- The tools island has **one host-owned icon segment track**, including Bot
  only when a shell is mounted. `tools_rect` always describes the whole island
  in Files/Search/Git/Bot modes. `tools_shell_content` selects Bot and delegates
  only the body below `TOP_BAR` to ADE. Host drawing, tooltips, native window
  hit testing and pointer routing retain the shared header; native tree/search/
  commit drawing and body hit regions are suppressed for shell content.
  `on_tools_tab_clicked`, `on_bot_tab_clicked` and `on_tools_collapsed` update
  ADE mode and geometry synchronously. The segment widths adapt together to
  leave room for collapse and native window controls. Classic Winc keeps its
  existing three-segment behavior and has no Bot segment.

The Bot tools integration requires these reviewed `winc-app` adapters:

| Source under `crates/winc-app/src/` | Responsibility |
| --- | --- |
| `shell.rs` | Content ownership metadata and selection/collapse callbacks |
| `app.rs` | Immediate layout, stale body-hit cleanup and focus handoff |
| `app/git/commit/view_state.rs` | Shared segment geometry and native content bounds |
| `app/workspace/global.rs` | Hidden search view visibility |
| `app/hover.rs` | Shared collapse target |
| `app/input/mouse/regions.rs` | Shared header selection, hover and regression tests |
| `app/input/mouse/target.rs` | Header controls excluded from caption dragging |
| `app/lifecycle/events.rs` | Header/body pointer routing and hover cleanup |
| `icons/agent.rs` | Bot icon in the native stroke style |
| `view/workspace/panel.rs` | Single icon track, selection, collapse and tooltips |
| `view/workspace/sidebar.rs` | Native body drawing suppressed for Bot content |
- `HostContext::controls_right_inset`: width reserved for native window control
  buttons on frameless Windows/Linux title bars.
- `HostActions::pick_folder` and `ShellHost::on_folder_picked`: reuses the host
  OS folder picker (`UserEvent::Picked(Pick::OpenFolder, _)`).
- Dynamic `caption_exclude_rects` synced via `sync_window_input()` (including
  dividers and the top bar strips of `agent_rect`, `editor_rect`, and
  `tools_rect`) so clicks work under Windows `WM_NCHITTEST`.

## Runtime persistence and transcript buffer

- `InProcessTransport::start` waits on a one-shot readiness channel until
  `Engine::new` loads `ade-state.json`, normalizes projects/worktrees, and
  publishes the initial snapshot so the first UI frame restores previously
  opened projects, visible worktrees, selection, column ratios (`navRatio` /
  `rightRatio`), and right-pane state.
- `winc-ade-runtime` maintains a bounded in-memory `transcripts` map per session
  (`MAX_TRANSCRIPT_ITEMS = 200`, `MAX_TRANSCRIPT_TEXT_BYTES = 64 KiB`).
  Transcript entries remain in memory and are not persisted in `ade-state.json`.

## Shell layout (`crates/winc-ade-app/src/`)

- `layout.rs`: pure floating-island geometry (`AdeLayout`) with
  `RightPaneMode`:
  - **`Tools` (default)**: `nav` + `main` (`winc-agent`) + `tools` (classic Winc
    sidebar with left-aligned `Files` / `Search` / `Git` tabs on the top row
    aligned with window controls and no project-switcher chevron).
  - **`Review`** (entered when clicking a file/diff in `main`): `nav` + `main` +
    `review` (editor/diff/preview with a right-collapse `icons::collapse`
    `→|` button); `tools` hidden. `review` and `main` split the space right of
    `nav` **`50% / 50%`** by default (dragging adjusts a transient
    `review_ratio` without overwriting `rightRatio`). Clicking a new file
    replaces clean existing review tabs; closing the last tab auto-collapses
    back to `Tools`.
  - **`FullscreenEditor`** (entered when clicking a file in `tools`): `nav` +
    `review` + `tools`; `main` hidden for full-featured editing.
  - Collapsing `review` calls `sync_layout_rects()` and `apply_shell_layout()`
    immediately (same-frame switch), returning to `Tools`, restoring `main`,
    and bringing back the previous `rightRatio` width.
  - Default column ratios are **`15% : 70% : 15%`** (`navRatio` / `rightRatio`
    in `ade-state.json`); dragged ratios are persisted and restored across
    launches and window resizes.
- `draw.rs`: renders the native Winc backdrop (`p.frame_bg`), floating islands
  with draggable `ISLAND_GAP = 6px` dividers, unified left-nav search across
  Bots, projects, worktrees, and live/saved `agent_sessions` (auto-expanding
  matching rows), collapsible `Bots` (empty by default; collapsing hides the
  list and header buttons and renders a `>` pill plus circular Bot avatar
  thumbnails inline to open each Bot's active or newest chat; `+` opens
  the `新建 / 编辑 Bot` modal with client picker, optional system prompt, and
  folder picker; each Bot card defaults to collapsed, opens a new chat if empty, uses a right-side `>`/`v` chevron to toggle sub-sessions, and
  exposes `打开聊天` / `新建会话` / `重命名 / 编辑` / `打开 Bot 目录` /
  `展开/收起会话列表` / `删除 Bot` via right-click context menu) and `项目` / ordered worktree
  cards (generous padding, calm neutral-gray active highlight matching Orca
  (`p.selected_inactive` with no accent border), near-zero inactive tint
  (`p.group_bg.alpha(0.04)`), running spinner driven by `nav_animating`, subtle
  green check in place of the timestamp for unseen successful background turns,
  neutral-gray active session pill (`p.hover`, keeping the theme's built-in
  alpha rather than overriding it) only inside the active worktree), and the
  `26px` bottom status bar.
- `crates/winc-ade/build.rs`: reuses `crates/winc/build_icon.rs` to embed
  `xtask/assets/krabo/krabo.ico` into Windows `krabo.exe` (while keeping
  the binary name isolated from classic `winc.exe`).
- `lib.rs`: connects pointer, real-time divider capture, scroll wheel,
  keyboard, clipboard, IME preedit/commit, folder picker callback, Bot modal and
  right-click menu lifecycle, immediate `sync_layout_rects()` panel switches,
  and `RuntimeClient` via `ShellWake`.
- Bot content uses secondary tabs **概览 / 任务 / 会话 / 文件 / 计划**. Explicit
  entry into Bot or a change of Bot selects Overview; rendering the same Bot
  preserves the user's detail tab and scroll. Following the active host
  session happens only when its worktree/backend/session identity changes,
  so a manual Bot selection is not overwritten by the next frame.
- `draw/bot_overview.rs` projects the existing scoped items, live sessions,
  dispatches, schedule definitions and local run state. Received Open Items
  are Bot tasks, separate from owner attention (`ShellAgentSession.waiting`,
  derived from actual approval/elicitation queues). Worker sessions are linked
  by `dispatch_id` to that Bot's dispatches, never by shared worktree path.
  Active sessions and queued/
  running dispatches describe ongoing work without progress estimates.
  Next steps include only enabled schedules with a recorded `next_run_at`;
  there is no generated suggestion or inferred continuation. Recent activity
  uses positive `updated_at` values on items/dispatches and `last_run_at` on
  schedules, sorted newest first and bounded to twelve rows. Live monotonic
  completion instants are not presented as wall-clock event timestamps.
  Task and schedule links bring the exact record into its detail tab; session
  and worktree links reuse existing navigation. No event store, runtime
  persistence, IPC or approval policy is added.

## Deferred / TODO

Phase 0–6 are complete. These items are intentionally deferred until a concrete
daily-use need arises:

- Default auto-spawn of `winc-aded` and migrating the mounted `winc-agent`
  backend pool into `winc-aded` (`WINC_ADE_DAEMON=1` remains opt-in with
  automatic fallback to `InProcessTransport`).
- Native Windows Named Pipe / Unix Domain Socket IPC transport.
- Inline diff comments and `TurnCheckpoint` rollback.
