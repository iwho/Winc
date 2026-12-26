# Winc ADE UI Architecture (Phase 2)

This document describes the Phase 2 interactive desktop shell implemented in
`winc-ade-app` and the minimal adapter extensions in `winc-app`.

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
    hidden (`TODO(ade)` for future history placement); worktree selection is
    owned by the left navigation island.
  - Top tabs operate strictly at session granularity across all backends
    (active + parked), showing each client's official SVG icon and ellipsized
    session title (max width `180px`), with a `+` button right after the tabs
    opening the client picker (`Codex`, `Claude`, `Antigravity`, `OpenCode`).
  - Creating a session or opening a new worktree shows an **optimistic pending
    tab** immediately before ACP connects, ordered with a global monotonic
    sequence (`next_global_session_order`) so new tabs always appear on the far
    right and stay in place once connected.
  - Parallel sessions inside the same worktree are unrestricted in ADE mode
    (multi-write warnings and backend-switch blocking are disabled; parked
    backend providers are polled alongside the active backend).
  - Parked worktree providers stay alive for **`30 minutes`**
    (`SHELL_PARKED_PROVIDER_GRACE`) so switching between worktrees is instant
    without reconnecting; `restore_agent_context` assigns `workspace_root` before
    connecting so `connect_agent()` never binds a panel to the previous
    worktree.
  - Conversation body and composer are horizontally centered with
    `agent.contentMaxWidth` (default **`960px`**, range `0..=2400`, `0` =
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
  are persisted in `ade-state.json` under `agentTabs`; on restart or first
  visit, `restore_shell_tabs` populates unloaded stubs and auto-resumes the
  active session's transcript via `Command::Resume`.
- `ShellFileOpenSource` (`Agent`, `Tools`) and `ShellHost::on_file_opened`:
  automatically transitions `RightPaneMode` when opening a file/diff.
- `FrameMeta`: `agent_rect`, `editor_rect`, `tools_rect`, and
  `capturing_pointer` (prevents native islands from stealing pointer events
  during divider drags).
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
    `review` (editor/diff/preview with `×` close button); `tools` hidden.
    `review` and `main` split the space right of `nav` **`50% / 50%`** by
    default (dragging adjusts a transient `review_ratio` without overwriting
    `rightRatio`).
  - **`FullscreenEditor`** (entered when clicking a file in `tools`): `nav` +
    `review` + `tools`; `main` hidden for full-featured editing.
  - Closing `review` returns to `Tools`, restores `main`, and brings back the
    previous `rightRatio` width.
  - Default column ratios are **`15% : 70% : 15%`** (`navRatio` / `rightRatio`
    in `ade-state.json`); dragged ratios are persisted and restored across
    launches and window resizes.
- `draw.rs`: renders the native Winc backdrop (`p.frame_bg`), floating islands
  with draggable `ISLAND_GAP = 6px` dividers, collapsible `Bots` (empty by
  default) and `项目` / ordered worktree cards (generous padding, calm
  neutral-gray active highlight matching Orca (`p.selected_inactive` with no
  accent border), near-zero inactive tint (`p.group_bg.alpha(0.04)`), running
  spinner driven by `nav_animating`, subtle neutral-gray active session pill
  (`p.hover`, keeping the theme's built-in alpha rather than overriding it) only
  inside the active worktree), and the `26px` bottom status bar.
- `lib.rs`: connects pointer, real-time divider capture, scroll wheel,
  keyboard, clipboard, IME preedit/commit, folder picker callback, file-open
  mode transitions, and `RuntimeClient` via `ShellWake`.

## Deferred / TODO

- **Bots creation (`小秘书` / custom bots)**: `Bots` starts empty by default;
  UI flow and runtime lifecycle for creating/managing bots are deferred.
- **History button entry**: hidden from the mounted `winc-agent` sub-header
  (`TODO(ade)` in `view/agent/header.rs`) pending placement design.
- **Out-of-process daemon (`winc-aded`)**, Personal Harness (`Recall` /
  `LearnQueue`), hunk-level diff actions, and `TurnCheckpoint` rollback belong
  to later phases.
