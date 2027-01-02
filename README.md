<p align="center">
  <img src="./xtask/assets/krabo/icon.svg" alt="Krabo" width="112" />
</p>

<h1 align="center">Krabo</h1>

<p align="center">
  One person, an AI engineering team.<br/>
  Krabo is an open-source native desktop workbench. Give Bots separate Git worktrees to code in parallel, then inspect diffs, reviews and approval requests in one window.
</p>

<p align="center">
  English | <a href="./README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <a href="https://krabo.dev"><img alt="Website" src="https://img.shields.io/badge/Website-krabo.dev-FD5541" /></a>
  <a href="https://github.com/iwho/krabo/releases/tag/ade-v0.6.2"><img alt="Release" src="https://img.shields.io/badge/Release-ade--v0.6.2-blue" /></a>
  <a href="https://github.com/DEEIX-AI/Winc"><img alt="Upstream" src="https://img.shields.io/badge/Upstream-DEEIX--AI%2FWinc-black" /></a>
  <a href="./LICENSE"><img alt="License" src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue" /></a>
  <img alt="Platforms" src="https://img.shields.io/badge/Platforms-macOS%20%7C%20Linux%20%7C%20Windows-555" />
</p>

<p align="center">
  <a href="https://krabo.dev">krabo.dev</a> ·
  <a href="https://github.com/iwho/krabo/releases/tag/ade-v0.6.2">Releases (ade-v0.6.2)</a> ·
  <a href="#upgrade--rollback-guide">Upgrade Guide</a> ·
  <a href="#build-from-source">Build from Source</a> ·
  <a href="https://github.com/DEEIX-AI/Winc">Upstream Winc</a>
</p>

<p align="center">
  <a href="./assets/workbench.webp"><img src="./assets/workbench.webp" width="100%" alt="Krabo workbench showing an approved search feature dispatched to a separate worktree, with progress on the right." /></a>
</p>

## Quick start

1. **Choose a build** — Match the download to your OS and CPU. Before upgrading, quit the old version and back up your settings.
2. **Connect an agent** — For example, install the Codex CLI, run codex login, check that codex is on your PATH and select Codex in Krabo.
3. **Create your first Bot** — Open a sample repository, create a reviewer Bot and set its working directory. Ask “Find the test entry points. List file paths and commands without changing files.”

[Download](https://github.com/iwho/krabo/releases/tag/ade-v0.6.2) · [Other agents](#prepare-local-agent-clis)

## Example · Add project search to the editor

1. **Plan** — Add project search. The architect defines a result as a file, line number and matching text.
2. **Build in parallel** — One Bot searches files in worktree A. Another builds the result list and click-to-open navigation in worktree B.
3. **Review and decide** — A reviewer checks ignore rules. A tester tries empty results and Chinese text. Inspect the diff and test report before deciding whether to merge.

## Download, Entries & Important Notices

### Release & Website

- Website (live): **[https://krabo.dev](https://krabo.dev)** — official download entry and release overview.
- Official release: **[https://github.com/iwho/krabo/releases/tag/ade-v0.6.2](https://github.com/iwho/krabo/releases/tag/ade-v0.6.2)**

Consistent with `main`, Krabo uses **krabo-only** packaging (built from `winc-ade` and `winc-pty`, without the legacy `winc-ade` wrapper or `winc-aded`). The `.github/workflows/ade-release.yml` workflow builds the three platform archives on `ade-v*` tags, and the official `ade-v0.6.2` release also attaches the Apple Silicon DMG (`Krabo-v0.6.2-macos-arm64.dmg`). `SHA256SUMS` covers all four release files:

- **macOS arm64 disk image (Apple Silicon)**: [`Krabo-v0.6.2-macos-arm64.dmg`](https://github.com/iwho/krabo/releases/download/ade-v0.6.2/Krabo-v0.6.2-macos-arm64.dmg) — ad-hoc signed, not notarized, and does **not** include the SSH remote server (`winc-server`).
- **Windows x64 portable archive**: [`Krabo-v0.6.2-windows-x64-portable.zip`](https://github.com/iwho/krabo/releases/download/ade-v0.6.2/Krabo-v0.6.2-windows-x64-portable.zip) — contains `krabo.exe`, `winc-pty.exe`, `conpty.dll`, `OpenConsole.exe`, `data/README.txt`, `LICENSE`, and `NOTICE`.
- **macOS arm64 archive**: [`Krabo-v0.6.2-macos-arm64.tar.gz`](https://github.com/iwho/krabo/releases/download/ade-v0.6.2/Krabo-v0.6.2-macos-arm64.tar.gz) — contains `krabo`, `winc-pty`, `LICENSE`, and `NOTICE`.
- **Linux x64 archive**: [`Krabo-v0.6.2-linux-x64.tar.gz`](https://github.com/iwho/krabo/releases/download/ade-v0.6.2/Krabo-v0.6.2-linux-x64.tar.gz) — contains `krabo`, `winc-pty`, `LICENSE`, and `NOTICE`.
- **Checksums (required)**: [`SHA256SUMS`](https://github.com/iwho/krabo/releases/download/ade-v0.6.2/SHA256SUMS) — covers all four release files listed above.

**Download & verify**: Download the package for your platform and `SHA256SUMS` from **[krabo.dev](https://krabo.dev)** or **[ade-v0.6.2 Releases](https://github.com/iwho/krabo/releases/tag/ade-v0.6.2)**, then verify its SHA-256 digest before launching:

```bash
# When all four release files and SHA256SUMS are in the same directory:
sha256sum -c SHA256SUMS          # Linux (GNU coreutils)
shasum -a 256 -c SHA256SUMS      # macOS

# Or verify a single downloaded file against its matching line in SHA256SUMS:
shasum -a 256 Krabo-v0.6.2-macos-arm64.dmg
# Windows PowerShell: Get-FileHash Krabo-v0.6.2-windows-x64-portable.zip -Algorithm SHA256
```

### Three-Platform `krabo` Entry & CLI

| Platform | Primary entry & CLI | Terminal helper | Optional standalone daemon (source build only) |
| --- | --- | --- | --- |
| macOS | `krabo` (`Krabo.app/Contents/MacOS/krabo`) | `winc-pty` | `winc-aded` (`-p winc-ade-runtime`) |
| Linux | `krabo` | `winc-pty` | `winc-aded` (`-p winc-ade-runtime`) |
| Windows | `krabo.exe` | `winc-pty.exe` | `winc-aded.exe` (`-p winc-ade-runtime`) |

- The `winc-ade` crate (`default-run = "krabo"`) now builds **only `krabo`** (the legacy `winc-ade` wrapper binary was removed for krabo-only packaging). `krabo` supports:
  - `workspaces`
  - `dispatch` (including `status`, `cancel`, `retry`)
  - `item`
  - `bot`
  - `schedule`
  - `-v` / `--version` (prints `krabo 0.6.2` when invoked as `krabo`, or `winc 0.6.2` for classic `winc`)
- By default, `krabo` runs an embedded loopback IPC server inside the GUI process (configurable via `ui.ipcEnabled` in `krabo-state.json` or `WINC_ADE_IPC=0/1`), writing discovery info to `krabo-ipc.json` (CLI discovery falls back to legacy `winc-aded.json` if absent). Setting `WINC_ADE_DAEMON=1` connects to a standalone `winc-aded` daemon instead (available when built separately via `cargo build --release --locked -p winc-ade-runtime`).
- The classic editor binary `winc` remains available when built separately (`-p winc`).
- On macOS, `Krabo.app` bundles `krabo.icns` generated from `xtask/assets/krabo/icon.svg`. On Windows MSVC builds, `crates/winc-ade/build.rs` embeds `xtask/assets/krabo/krabo.ico` into `krabo.exe`.

> [!WARNING]
> **No Auto-Update & Not Notarized**
> - **No in-app auto-update**: Krabo builds intentionally omit `WINC_UPDATE_CHANNELS`, `WINC_UPDATE_PUBLIC_KEY`, and macOS `Sparkle.framework` / `WincUpdateFeeds`, so official `winc.si` releases never overwrite your build. Upgrades are manual via GitHub Releases.
> - **Not notarized**: The official `Krabo-v0.6.2-macos-arm64.dmg` and local macOS builds are ad-hoc signed without Apple Developer ID notarization (and the DMG does not include the SSH remote server). Downloaded macOS copies may require manually allowing launch in system security settings on first open. Always check `SHA256SUMS` on the release page.

## What Krabo Includes

Krabo (`krabo`, built from crate `winc-ade`) builds directly on Winc's editor engine (`winc`):

- **Floating-Island Desktop Workbench**: Native Rust + `cpui-render` shell with left navigation (`nav`), central Agent workspace (`main`), right `review` / `tools` / `bot` / `terminal` split panes, and a bottom status bar with proxy status indicator and settings — zero Electron or WebView bloat.
- **Bot-First Architecture (Bot Home & Pure-Rust Memory)**: Each Bot owns an isolated control directory (`<krabo_state_dir>/bots/<id>/`) containing managed files (`bot.json`, `AGENTS.md`, `CLAUDE.md` pointing to `@AGENTS.md`, and `.agents/skills` / `.claude/skills` links to `skills/`) plus user/Bot-owned assets (`SOUL.md`, `MEMORY.md`, `memory/<topic>.md`). External project directories (`workspace_dir`) remain strictly isolated so managed files never pollute Git repositories. A pure-Rust built-in memory engine handles secret filtering, deduplication, keyword/CJK-bigram recall, and token-budget truncation.
- **Bot Coordination & Delivery**:
  - Isolated Git worktree task dispatch (`dispatch`, with `status`, `cancel`, `retry`), task handoffs (`item`), Bot management (`bot`), and scheduled runs (`schedule`);
  - Delivery overview action cards/buttons, unified Inbox notifications, lightweight implementation confirmation popup in Bot chat, and inline `@bot` mentions in workspace chats;
  - Context-isolated right sidebar (Bot vs worktree views) and optional right-sidebar native terminal.
- **Native Multi-Backend Agent Integration**:
  - Native **Codex** (`codex app-server`);
  - **ACP v1 (Agent Client Protocol)** for **Claude** (`claude-agent-acp`), **Antigravity** (`agy acp`), and **OpenCode** (`opencode acp`), with pooled backend reuse across worktrees;
  - Multi-session tabs, instant draft tabs, non-blocking tab prewarm, granular approval cards, per-turn Revert checkpoints, streaming Markdown with syntax highlighting, clickable file links jumping straight to editor lines or native hunk-level / side-by-side word-level **Git Diff**, and **Plan / Review / Compact** workflows.
- **Krabo Brand Isolation**: Uses the Krabo `01` icon (`xtask/assets/krabo/icon.svg` on macOS, `xtask/assets/krabo/krabo.ico` on Windows) across the welcome shell, About page (with upstream-only Community/Discord/Sponsor links hidden), macOS `Krabo.app` bundle, menus, and `krabo --version` output while preserving upstream Winc attribution.

> Architecture & setup docs:
> [Krabo Workflow](docs/architecture/krabo-workflow.md) ·
> [Upstream Sync](docs/architecture/upstream-sync.md) ·
> [Bot Home & Built-in Memory](docs/architecture/bot-home.md) ·
> [Bot Coordination](docs/architecture/bot-coordination.md) ·
> [ADE Runtime](docs/architecture/ade-runtime.md) ·
> [ADE UI](docs/architecture/ade-ui.md) ·
> [ADE Right Terminal](docs/architecture/ade-right-terminal.md) ·
> [Agent Runtime](docs/architecture/agent-runtime.md) ·
> [Winc Agent Setup](crates/winc-agent/README.md) ·
> [Comparison vs Zed & Other Tools](crates/winc-agent/COMPARISON.md).

## FAQ

1. **Which agents work here? What about cost?** — Connect Codex, Claude, Antigravity or OpenCode. Your provider determines sign-in requirements, quotas and charges.
2. **Where does my data go?** — Code lives in your workspace. Each local Bot Home stores instructions and memory. Agents may send context to model providers. Check provider settings and project permissions first.
3. **How do I control changes?** — Limit the working directory and agent permissions. Check diffs and tests before merging. Worktrees separate edits but do not enforce permissions.
4. **How do I upgrade?** — Quit the old version and back up data and settings. Check the download checksums and signing notes. Run only one version at a time.

## Upgrade & Rollback Guide

Standard installs now store Krabo state in a sibling `krabo/` directory (separate from classic Winc's `winc/` state directory), while keeping `config.json` in the existing platform config directory:

| Platform | Krabo state directory | Config (`config.json`) |
| --- | --- | --- |
| macOS | `~/Library/Application Support/krabo/` | `~/Library/Application Support/winc/config.json` |
| Linux | `$XDG_STATE_HOME/krabo/` (default `~/.local/state/krabo/`) | `$XDG_CONFIG_HOME/winc/config.json` (default `~/.config/winc/config.json`) |
| Windows | `%LOCALAPPDATA%\krabo\` (or `<exe_dir>\data\` in portable mode) | `%APPDATA%\winc\config.json` (or `<exe_dir>\data\config.json` in portable mode) |

Key files inside the Krabo state directory: `krabo-state.json` (schema v1), `delivery.json`, `bots/`, `nav-tree.json`, and `krabo-ipc.json`.

**Automatic legacy migration**: On startup, `krabo` (and standalone `winc-aded`) runs a non-destructive, idempotent migration (`migrate_legacy_data()` in `crates/winc-ade-runtime/src/store.rs`) that copies legacy `ade-*` data only when the source exists and the destination does not:

- `ade-state.json` → `krabo-state.json` (atomic file copy)
- `ade-nav-tree.json` → `nav-tree.json` (atomic file copy)
- `ade-delivery.json` → `delivery.json` (atomic file copy)
- `ade-bots/` → `bots/` (staged via `.bots.migrating` then renamed; symlinks targeting paths under `ade-bots/` are rewritten to point under `bots/`)

Existing destination files/directories are never overwritten, and legacy `winc/ade-*` sources are preserved for rollback. `winc-aded.json` is not migrated; CLI discovery prefers `krabo-ipc.json` and falls back to legacy `winc-aded.json` when absent. Portable Windows installs stay self-contained inside `<exe_dir>\data\`, where `krabo_state_dir()` resolves to the same directory and performs the same non-destructive `ade-*` copy in place.

> [!IMPORTANT]
> Follow these five rules whenever upgrading:
> 1. **Back up first**: Copy both your `krabo/` state directory and legacy `winc/` directory (or Windows portable `data\`) before replacing binaries.
> 2. **Close all old instances**: Fully quit every running `Krabo`, legacy `winc-ade`, and standalone `winc-aded` process before upgrading.
> 3. **Let migration run**: Replace the app bundle or binaries and launch the new `krabo`. Legacy `winc/ade-*` data is copied automatically on first launch — do not delete it before verifying.
> 4. **Never run two instances concurrently**: Do not run old `winc-ade` and new `krabo` (or multiple versions) simultaneously, to avoid conflicting state writes and IPC discovery files.
> 5. **Rollbackable**: Keep the previous version's app/binaries and your backup. Because migration never deletes or modifies legacy `winc/ade-*` data, to roll back simply quit `krabo`, restore the previous binaries, and launch the previous version. Note that changes made after upgrading are written to `krabo/` (or the new filenames and `bots/` inside portable `data\`) and are not written back to legacy `ade-*` files; restore from your backup only if you need an earlier snapshot.

## Credits & Background

First and foremost, deep appreciation goes to **[DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc)** (`GPL-3.0-or-later`, Copyright 2026 Chenyme and DEEIX AI) and **[CPUI](https://github.com/DEEIX-AI/cpui)** (`cpui-render`). Built with Rust and its own CPU renderer, Winc delivers ~0.1s cold start, ~35 MB RAM with a 100 MB file open, and instant responsiveness on every scroll, jump, and diff.

### Branch Model & Relationship with Upstream

Upstream `DEEIX-AI/Winc` focuses on remaining a pure, ultra-lightweight editor without an integrated Agent sidebar. Krabo respects that direction and builds a native multi-Bot AI development workbench on top of Winc's fast core:

- **`main`** is Krabo's daily mainline (feature, fix, release, and reviewed upstream sync branches merge into `main`; Bot dispatches pass `--base main`);
- **`winc-ade`** preserves historical commits and is no longer the daily mainline;
- **`dev`** stays compatible with upstream mirroring and CI rules;
- **`upstream/*`** tracks reviewed syncs from `DEEIX-AI/Winc` before merging into `main` (currently synced through upstream `v0.4.408`).

See [Krabo Branch, CI & Collaboration Workflow](docs/architecture/krabo-workflow.md) and [Upstream Sync Guard](docs/architecture/upstream-sync.md) for details.

## Build from Source

Requires Rust `1.99.1` (`rust-toolchain.toml` selects the toolchain automatically):

```bash
git clone -b main https://github.com/iwho/krabo.git
cd krabo

# Build Krabo (`krabo`) and terminal helper (`winc-pty`) — matches ade-release.yml
cargo build --locked --release -p winc-ade -p winc-pty

# Optional: also build standalone loopback daemon (`winc-aded`)
cargo build --locked --release -p winc-ade-runtime

# Run Krabo directly (default-run = "krabo")
cargo run --locked --release -p winc-ade

# Optional: build the classic Winc editor with Agent sidebar
cargo build --locked --release -p winc -p winc-pty
cargo run --locked --release -p winc -- <path>
```

Keep `krabo` and `winc-pty` together in `target/release/` so the integrated terminal works. On Windows, fetch ConPTY with:

```powershell
./release/windows/conpty.ps1 -Destination target/release -Target x86_64-pc-windows-msvc
```

### macOS Local Packaging (Ad-Hoc, Non-Notarized)

```bash
cargo xtask app         # outputs target/release/bundle-krabo-app/Krabo.app (dev.krabo.app, binary: krabo)
cargo xtask dmg         # outputs target/release/bundle-krabo-dmg/Krabo-<version>-<arch>.dmg
cargo xtask krabo-icon <path>  # generates full-size macOS .icns from xtask/assets/krabo/icon.svg
cargo xtask krabo-ico <path>   # generates multi-size Windows .ico from xtask/assets/krabo/icon.svg

# Install to /Applications/Krabo.app and verify signature (separate from /Applications/winc.app)
rm -rf /Applications/Krabo.app && ditto target/release/bundle-krabo-app/Krabo.app /Applications/Krabo.app
codesign --verify --deep --strict /Applications/Krabo.app
```

Portable mode on Windows stores settings and state in a `data` directory beside the executable (`krabo.exe` / `winc.exe`), falling back to the user profile directory when absent.

### Prepare Local Agent CLIs

| Backend | Command launched | Local setup |
| --- | --- | --- |
| Codex | `codex app-server` | Install Codex CLI and run `codex login` (optionally set `agent.executable` in `config.json`) |
| Claude | `claude-agent-acp` | Run `npm install -g @agentclientprotocol/claude-agent-acp` and configure Claude credentials |
| Antigravity | `agy acp` | Install Antigravity CLI, run `agy acp --login`, and ensure `agy` is in `PATH` |
| OpenCode | `opencode acp` | Install OpenCode CLI, ensure `opencode` is in `PATH`, and run `opencode auth login` |

See [crates/winc-agent/README.md](crates/winc-agent/README.md) for backend details and troubleshooting.

---

## Core Editor Inherited from Upstream Winc

All core editor benchmarks and capabilities below are inherited from [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc).

### Benchmarks

| Measure | Result |
| --- | --- |
| Cold start to first frame | 95 ms |
| Memory with a 100 MB file open | 35 MB |
| Opening a 3.9 GB file with 41 million lines | 154 ms |
| Keystroke to frame | 1.0 ms |
| Frame time while scrolling | 0.6 ms |

Measured on macOS by upstream Winc; results vary with hardware and system load.

### Core Capabilities

| Area | Capabilities |
| --- | --- |
| Editing | Multiple cursors, find and replace, split panes, native input methods, smooth scrolling in gigabyte-sized files, interactive color picker, and a Vim mode that also works in previews, the file tree, and Git logs |
| Syntax | Highlighting for common programming, markup, data, and configuration languages, with lightweight go-to-definition and find usages that need no language server |
| LSP | Language Server Protocol support with completions, hover, diagnostics, inlay hints, go-to-definition, find references, rename, and code actions, using built-in or project-selected servers |
| Formatting | Whole-file formatting through rustfmt, Prettier, Black, Ruff, gofmt, and other external tools |
| Preview | Live-editable Markdown with outline, math, and Mermaid diagrams, plus images, SVG, PDF and LaTeX (macOS and Windows, and PDF on Linux with poppler-utils), Word documents, and spreadsheets, with the source one click away |
| Git | Multi-repository support, worktrees, side-by-side diffs with word-level highlights, all uncommitted changes in one tab, staging area or checkbox commits, hunk staging, push, commit graph with branch tree and working-tree comparison, and blame |
| Project | A file tree, quick open, and project search that follows `.gitignore` and `files.exclude`, in the sidebar or a dialog, with results as a list or a tree |
| Terminal | An integrated terminal with split panes, tab groups, independent light/dark theme, and automatic project Python environments; save run configurations in `.winc/run.json`, or run the current Python or shell script in the terminal |
| Remote | SSH remote: edit, search, format, use Git, and open terminals in folders on Linux, macOS and Windows hosts; on Windows, open folders in WSL distributions (`Krabo-v0.6.2-macos-arm64.dmg` does not include the SSH remote server `winc-server`) |
| Plugins | Extensible plugin system for custom commands, themes, languages, and language servers |
| Interface | Built-in light and dark themes, custom themes from JSON files, and a complete interface in English, Simplified Chinese, and Traditional Chinese |
| Modules | Git, the terminal, SSH remote, LSP, and plugins can each be turned off; the start page sets up appearance, theme, language, and modules on first launch |
| Updates | Official `winc.si` auto-updates are disabled in Krabo / fork builds; upgrade manually from [Releases](https://github.com/iwho/krabo/releases/tag/ade-v0.6.2) |

On touchscreens, tap to press buttons and place the caret, double-tap to select a word, swipe to scroll, drag scrollbars and dividers, and hold for 500 ms to open the context menu. On Windows, the title bar and window edges also respond to touch, with the same snapping as the mouse.

Image, SVG, and PDF previews zoom with Ctrl (⌘ on macOS) and the wheel, a pinch, or Ctrl/⌘ with `+`, `-`, and `0`, keeping the point under the pointer in place. Scroll or drag to pan, and double-click to fit the window again.

### Classic Editor Command Line (`winc`)

```bash
winc .                  # open the current folder
winc -a .               # add the current folder to the current window
winc file.rs:12:5       # open a file at a line and column
winc file.rs 12 5       # line and column as separate arguments (existing paths take priority)
winc --wait file        # wait until the tab closes, for example as the Git editor
cargo build 2>&1 | winc -   # read standard input
```

On macOS the app is launched by the system and does not inherit your shell environment. Run `winc --new-instance` to keep it (also helpful when Agent CLIs rely on shell environment variables).

## Development & Crate Architecture

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
cargo test --workspace --locked --no-fail-fast
cargo xtask test --all              # macOS / Linux: enforces layers, <= 1500 lines, and tests
cargo xtask bench                   # measure startup, memory, and scrolling against budgets
cargo xtask locate token_summary --area agent
cargo xtask docs --check            # validates AGENTS.md and architecture maps
cargo xtask boundary --scope agent --strict
```

Start with [AGENTS.md](AGENTS.md) and the [context map](docs/architecture/context-map.md) when changing or investigating code with an AI agent. The locator prints bounded `path:line` results, puts definitions before usages, and ranks tests and generated code last.

The interface is written in Rust. Windows come from `winit`, and rendering is done on the CPU by [CPUI](https://github.com/DEEIX-AI/cpui)'s renderer, `cpui-render`. The workspace is split into crates by responsibility:

| Crate | Responsibility |
| --- | --- |
| `winc-ade` | **(Krabo)** Executable entry point: builds `krabo` (`default-run = "krabo"`) |
| `winc-ade-app` | **(Krabo)** Floating-island desktop shell, Bot UI, unified search, and review/tools/bot/terminal split layout |
| `winc-ade-runtime` | **(Krabo)** UI-independent runtime: Bot Home & pure-Rust memory engine, `krabo-state.json` persistence & legacy migration, worktree/diff/delivery helpers, scheduling, and optional `winc-aded` daemon/IPC |
| `winc-agent` | **(Fork addition)** UI-independent coding agent client: Codex App Server, ACP v1 protocols, pooled backends, sessions, approvals, and events |
| `winc-core` | Text, editing, undo, and diffing, independent of the interface |
| `winc-syntax` | Syntax highlighting: built-in `limn` grammars and runtime hybrid-DFA language definitions |
| `winc-search` | Project search, `.gitignore` and `files.exclude` filtering, and background search workers |
| `winc-lsp` | Language Server Protocol client, server lifecycle, and protocol types |
| `winc-editor` | Editor logic: documents, file tree, Git, and formatting |
| `winc-emoji` | Emoji metadata and lookup tables |
| `winc-vim` | Vim mode without the interface: key notation, the command table, parsing, and evaluation |
| `winc-backend` | File system access for local paths and for paths on remote hosts |
| `winc-server` | The server process that runs on a remote host and serves file operations over SSH |
| `winc-watch` | Watches folders on the machine that holds them (WSL distributions, remote hosts) |
| `winc-preview` | Previews for images, SVG, Markdown, PDF, Word documents, and spreadsheets |
| `winc-typeset` | Layout for the Markdown preview |
| `winc-pty` | Terminal emulation and the pseudo-terminal helper process |
| `winc-config` | Configuration and state files |
| `winc-theme` | Theme colors, file-type icon tokens, dimension constants, and VS Code theme import |
| `winc-keymap` | Shortcut action table, key parsing, presets/custom bindings, and VS Code/JetBrains keymap import |
| `winc-layout` | Window geometry, settings page layout, dialogs, and overlay layout calculations |
| `winc-i18n` | Interface strings (Fluent bundles) |
| `winc-version` | The product version, read from the `VERSION` file |
| `winc-app` | The application: windows, events, and views (including `app/agent` and `view/agent`) |
| `winc` | The classic editor executable entry point, which calls into `winc-app` |
| `xtask` | Development automation: tests, benchmarks, syntax generation, icons, and macOS packaging |

## Contributing

Contributions are warmly welcome! To collaborate cleanly with upstream:

- **Krabo workbench, Bot Home, Agent backends, AI review UX, and fork builds**:
  Open issues or submit pull requests against **`main`** on `https://github.com/iwho/krabo` (see [Krabo Workflow](docs/architecture/krabo-workflow.md); Bot dispatches must pass `--base main`). Before submitting, verify `fmt`, `clippy -D warnings`, `rustdoc -D warnings`, workspace tests, and the ≤ 1500 lines/file limit.
- **Core editor capabilities and general bugs** (editing, rendering, Git, terminal, SSH, previews unrelated to Krabo/Agent):
  Please contribute upstream to [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc) (following [CONTRIBUTING.md](.github/CONTRIBUTING.md) and [CLA.md](.github/CLA.md)); accepted upstream changes are synced into `main` through reviewed `upstream/*` branches.

> Looking for pure upstream Winc without Agent features? Visit [winc.si](https://winc.si/downloads) or [DEEIX-AI/Winc Releases](https://github.com/DEEIX-AI/Winc/releases).

## License

This derivative work is licensed under the [GNU General Public License, version 3](LICENSE) or (at your option) any later version (`GPL-3.0-or-later`). Versions before 0.2.0 were released under the Apache License, Version 2.0. Copyright and third-party notices are listed in [NOTICE](NOTICE).
