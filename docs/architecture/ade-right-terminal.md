# ADE right sidebar terminal

ADE owns the right sidebar mode and status button. `RightPaneMode::Terminal`
uses the existing Tools/Bot island geometry and shared Files/Search/Git/Bot
header. The terminal status button opens that mode or collapses the sidebar;
the sidebar button and shared tabs can switch back to tools.

Across the crate boundary, `winc-app::shell::FrameMeta` identifies terminal
content separately from shell-owned Bot content. `HostActions` requests opening
the native terminal with the selected worktree (project fallback) as initial cwd.
`winc-app` owns the existing terminal helper, sessions, input and rendering. No
Agent protocol, approval policy, new PTY or dependency is involved.

The host maps the primary native terminal dock below the shared sidebar header.
Hidden docks have empty geometry and terminal focus returns to the visible
editor or Agent. Switching modes never closes tabs or terminates the helper.
Opening again focuses the retained dock; cwd is used only when creating its
first tab. Classic Winc layout remains on its existing path.

Shell-owned docks have fixed layout. Native headers hide move-to-editor,
maximize and position controls; command and context-menu entries are disabled.
The underlying layout methods also reject those operations, including terminal
tab drops into the editor or another dock, before moving sessions or saving
configuration. Creating editor terminals is unavailable in this shell layout.
Splits and tab ordering within the primary dock remain available.

Validation covers status-button dispatch, sidebar modes and geometry, native
host actions, cwd, focus and helper-backed process survival across hiding.

The ADE test renders the status button and dispatches its mouse hit through
`on_window_event`. Host tests click the shared native header and render terminal
controls. On Windows, build `winc-pty`, set `WINC_PTY` to that executable and run
`cargo test -p winc-app shell_terminal -- --include-ignored` for the ConPTY test:
native IME input starts a delayed command, switches/hides the sidebar, ignores
hidden input and verifies a relative output file and the retained session.
