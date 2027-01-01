# Winc Agent Context Guide

This file is a routing map and working agreement, not a repository summary.
Keep global context small and load architecture notes only when the task needs
them.

## Branch workflow

See `docs/architecture/krabo-workflow.md`: `main` is Krabo's daily mainline, with
`feature/*`, `fix/*`, `release/*`, and `upstream/*` branches (`winc-ade`
history is preserved; `dev` remains CI-compatible). Bot dispatch should pass
`--base main` explicitly, and upstream sync goes through `upstream/*` with
review before merging into `main`.

## Context workflow

1. State the subsystem and the smallest source area that can answer the task.
2. Locate symbols before reading files:

   ```text
   cargo xtask locate <symbol-or-regex> --area <agent|app|editor|search|syntax|backend|config|all>
   ```

3. Read only the matching symbol and its immediate surroundings. For files over
   300 lines, use the locator or `rg` first; do not print the whole file.
4. Read `docs/architecture/context-map.md` when the task crosses two or more
   crates or when ownership is unclear.
5. Read at most one of the focused module documents below unless the change
   genuinely spans multiple subsystems.
6. Run the narrowest relevant crate/test command during iteration. Use
   workspace-wide tests for cross-crate changes or final validation.
7. Before finishing an Agent-only task, run
   `cargo xtask boundary --scope agent --strict`.

Do not preload `docs/architecture/agent-runtime.md`,
`docs/architecture/editor-data-flow.md`, or
`docs/architecture/syntax-pipeline.md`. Follow the routing table first.

## Area routing

| Task | Start here | Focused document |
| --- | --- | --- |
| Agent UI, sessions, menu, transcript | `crates/winc-app/src/app/agent` and `crates/winc-app/src/view/agent` | `docs/architecture/agent-runtime.md` |
| Codex App Server or ACP protocol | `crates/winc-agent/src` | `docs/architecture/agent-runtime.md` |
| Editor documents, commands, files | `crates/winc-editor/src` and `crates/winc-core/src` | `docs/architecture/editor-data-flow.md` |
| Project search, picker, prompt files | `crates/winc-search/src` and `crates/winc-editor/src/workspace` | `docs/architecture/editor-data-flow.md` |
| Syntax highlighting and language rules | `crates/winc-syntax/src` and `xtask/src/syntax.rs` | `docs/architecture/syntax-pipeline.md` |
| Window, layout, drawing, input | `crates/winc-app/src/app` and `crates/winc-app/src/view` | `docs/architecture/context-map.md` |
| Configuration and i18n | `crates/winc-config/src` and `crates/winc-i18n/locales` | `docs/architecture/context-map.md` |
| Remote files and watch services | `crates/winc-backend/src`, `crates/winc-server/src`, and `crates/winc-watch/src` | `docs/architecture/context-map.md` |

The locator returns definitions before ordinary usages and ranks test-only
matches last. Narrow the area or add a more specific regex when it reports
`truncated`.

The Agent boundary command treats `winc-agent`, `app/agent`, `view/agent`, and
agent-specific locale/state files as owned. Changes in `winc-app` integration,
configuration, or i18n are adapters and need explicit review. Other crates are
cross-crate changes. Use `--allow-adapter` or `--allow-cross-crate` only after
confirming the integration is necessary.

## High-noise areas

- Do not inspect `target/`, lockfile contents, or release output unless the task
  concerns build artifacts or dependencies.
- `crates/winc-syntax/src/lang/generated.rs` and
  `crates/winc-syntax/src/lang/generated` are generated. Edit the language
  definitions under `crates/winc-syntax/languages` and run
  `cargo xtask syntax`.
- `.tokens` files under `crates/winc-syntax/languages/tests` are fixtures, not
  implementation.
- `crates/winc-app/src/app/snapshot` contains broad offscreen visual tests. Open
  only the focused snapshot module unless UI behavior itself is under review.
- `Cargo.lock` is noisy during dependency work. Start with the relevant
  `Cargo.toml`; inspect lockfile diffs only after the dependency graph is known.
- `README.md` and `README.zh-CN.md` are user-facing duplicates. Read the one
  matching the requested language rather than both.

## Search and reading budget

- Use literal symbol names or a focused regex; avoid broad prose searches over
  the whole repository.
- Prefer `rg -n --max-count 20 -g '*.rs' <pattern> <directory>`.
- Start with file paths, symbols, and line numbers. Expand to surrounding code
  only after a candidate is identified.
- Summarize command output. Do not paste entire test logs, directory trees, or
  large diffs into the conversation.
- When attaching editor context, prefer a selection or a focused range over a
  whole large file. Avoid repeating the same attachment on consecutive turns.

## Architecture invariants

- `winc-core` has no IO or UI dependency; `winc-editor` has no GUI dependency.
- `winc-app/src/app` handles state and events; drawing stays in `view`.
- `winc-agent` is UI-independent. UI state belongs in `winc-app/src/app/agent`.
- Provider commands and events cross the trait boundary in
  `crates/winc-agent/src/lib.rs`; keep backend-specific behavior inside that
  backend's module.
- Positions in `winc-core` and `winc-editor` are character offsets. Convert to
  bytes only at IO, encoding, or byte-limit boundaries.
- Language metadata under `crates/winc-syntax/src/lang/generated.rs` is
  generated from `crates/winc-syntax/languages`. Do not hand-edit generated
  syntax artifacts.
- Preserve approval requirements and output bounds in the Agent protocol.

## Validation

Worktree build isolation:
- Do not set or rely on a shared global `CARGO_TARGET_DIR` across worktrees.
- By default, let each worktree build into its own `target/` directory. If you must override the target directory, always isolate it per worktree (for example, `CARGO_TARGET_DIR=G:\cargo-target\<worktree-name>` or `--target-dir`).

Prefer these forms:

```text
cargo check -p <crate> --all-targets
cargo test -p <crate> <test-filter>
cargo xtask docs --check
cargo xtask boundary --scope agent --strict
```

Use `cargo test --workspace --locked --no-fail-fast`,
`cargo clippy --workspace --all-targets --locked -- -D warnings`, and
`RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked` when the
change crosses crate boundaries or is ready for final validation.

After changing public cross-crate flow, update the closest architecture map and
run `cargo xtask docs --check`.
