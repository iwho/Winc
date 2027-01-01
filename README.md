<p align="center">
  <img src="./crates/winc-app/assets/icon.svg" alt="winc" width="128" />
</p>

<h1 align="center">Winc Agent</h1>

<p align="center">
  An AI-first, ultra-lightweight human-in-the-loop editor for coding with AI agents (based on <a href="https://github.com/DEEIX-AI/Winc">DEEIX-AI/Winc</a>).
</p>

<p align="center">
  English | <a href="./README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <a href="https://github.com/DEEIX-AI/Winc"><img alt="Upstream" src="https://img.shields.io/badge/Upstream-DEEIX--AI%2FWinc-black" /></a>
  <a href="https://github.com/iwho/Winc/releases/latest"><img alt="Releases" src="https://img.shields.io/badge/Releases-agent--v0.4.4-blue" /></a>
  <a href="./LICENSE"><img alt="License" src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue" /></a>
  <a href="https://github.com/DEEIX-AI/cpui"><img alt="Built with CPUI" src="https://img.shields.io/badge/Built%20with-CPUI-6e40c9" /></a>
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024-b7410e" />
  <img alt="Platforms" src="https://img.shields.io/badge/Platforms-macOS%20%7C%20Linux%20%7C%20Windows-555" />
</p>

<p align="center">
  <a href="https://github.com/iwho/Winc/releases/latest"><img alt="Download Winc Agent" src="./.github/assets/download-en.svg" /></a>
</p>

## Credits & Background

First and foremost, deep appreciation goes to **[DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc)** (`GPL-3.0-or-later`). Built with Rust and its own CPU renderer, Winc delivers something rare in modern editors: ~0.1s cold start, ~35 MB RAM with a 100 MB file open, and instant responsiveness on every scroll, jump, and diff.

### Why This Fork Exists

Upstream `DEEIX-AI/Winc` is committed to remaining a pure, ultra-lightweight editor and does not plan to include an integrated Agent sidebar in mainline. We respect that direction while having an everyday need for native Agent collaboration inside Winc. Therefore, this repository maintains a long-lived soft fork: `dev` cleanly mirrors `upstream/dev`, while **`winc-agent`** stays synced with upstream improvements and focuses on evolving native AI collaboration.

### Vision: AI-First Coding with Fast, Clear Human-in-the-Loop Control

Software engineering is shifting toward an **AI-first, human-in-the-loop** model:

- **AI writes most of the code**: Day-to-day implementation increasingly happens through dialogue and iteration with coding agents;
- **Humans still read, verify, and steer**: Developers constantly need to **read, understand, review, and refine** AI-generated code at high speed.

Existing tools leave an awkward gap:
- **Terminal CLI agents** (Codex CLI, Claude Code, etc.) excel at writing code, yet inspecting multi-file changes, reviewing side-by-side diffs, jumping to definitions, previewing Mermaid/Markdown docs, and selecting exact code context in a terminal is cumbersome;
- **Heavy AI IDEs** consume gigabytes of RAM, start slowly, and carry bloated machinery built for manual line-by-line typing.

**Winc Agent bridges this gap**: an AI-first workbench pairing top coding agents with a **sub-second, low-memory native code reader, diff reviewer, and editor**.

## What's New in Winc Agent & Krabo

Built on top of Winc's ultra-fast core, this fork now provides both the classic editor Agent sidebar (`winc`) and the standalone **Krabo** desktop workbench (package `winc-ade`, binary `krabo`):

- **Krabo Floating-Island Shell (`krabo`)**: An Orca-inspired native Rust + `cpui-render` desktop shell (`nav`, `main`, and `review` / `tools` split panes plus a bottom Git status bar and optional `winc-aded` loopback daemon) that mounts the real `winc-agent` panel, editor/diff reviewer, and file/search/Git sidebar with zero Electron/WebView bloat.
- **Bot-First Architecture (Bot Home & Built-in Memory)**: Bots are first-class role containers (`<ade_state_dir>/ade-bots/<id>/`) with managed `bot.json`, `AGENTS.md`, `CLAUDE.md` (`@AGENTS.md`), and multi-agent `skills/` links (`.agents/skills` & `.claude/skills` Junctions/symlinks), plus user-owned `SOUL.md`, `MEMORY.md`, and `memory/<topic>.md`. External project folders (`working_dir`) stay strictly isolated so managed files never pollute Git repositories. A pure-Rust built-in memory engine provides fail-closed secret filtering, deduplication, keyword/CJK-bigram recall, and strict token-budget truncation (replacing the legacy external `personal-harness` CLI).
- **Native Zero-Bloat Agent Integration**: Rendered directly with Winc's Rust + `cpui-render` engine. Spawns zero background agent subprocesses while closed, preserving Winc's ~0.1s startup and low memory footprint.
- **Protocol-Neutral Multi-Backend Support**:
  - Native **Codex** (`codex app-server`);
  - **ACP v1 (Agent Client Protocol)** support for **Claude** (`claude-agent-acp`), **Antigravity** (`agy acp`), and **OpenCode**, with pooled backend reuse across worktrees.
- **Multi-Session Tabs & Git Worktrees**: Run parallel sessions across backends and worktrees with instant draft tabs, non-blocking tab prewarm, and isolated Git worktrees to avoid write conflicts.
- **Human-in-the-Loop Code Review Flow**:
  - Streaming Markdown with syntax-highlighted code blocks, one-click code copy, tables, and math;
  - Granular approval cards (allow once / session / decline / cancel) and per-turn **Revert checkpoints**;
  - Clickable file links that jump straight to editor lines or open Winc's native hunk-level / side-by-side word-level **Git Diff**, automatically protecting unsaved buffers;
  - **Plan / Review / Compact** workflows, session history search/rename/fork, multi-file and image attachments, plus `@` project file and `/` command completion.

> Architecture docs: [Bot Home & Built-in Memory](docs/architecture/bot-home.md) · [ADE Runtime](docs/architecture/ade-runtime.md) · [ADE UI](docs/architecture/ade-ui.md) · [Winc Agent Setup](crates/winc-agent/README.md).

### Roadmap

- **Inline Diff & Code Review Comments to Agent**: Select lines in a diff or editor and attach a review note directly to the active Agent for targeted fixes;
- **Turn-Level AI Change Gutter Markers**: Highlight lines added or modified in the latest Agent turn so reviewers focus immediately on what changed;
- **Flexible ACP Presets**: Allow defining custom ACP commands and arguments in `config.json`, plus mid-turn steering over ACP;
- **Multi-Pane Attention Routing**: Leverage corner notices and status indicators to jump directly to background split panes waiting on approvals or completed turns.

### How Winc Agent Differs from Zed & Other Tools

While both are Rust-based native editors with ACP support, **Zed** aims to be a full-featured modern IDE (LSPs, debugger, extension ecosystem, GPU-driven GPUI), whereas **Winc Agent** focuses specifically on **AI-first coding paired with ultra-lightweight human code reading and review**: pure CPU rendering (`cpui-render`, zero GPU driver issues), ~0.1s cold start in tens of MB of RAM, built-in Mermaid/PDF/word-level Git Diff, plus native dual-pane Agents with Git Worktrees and zero account lock-in.

> For a full side-by-side breakdown and selection guide, see [Winc Agent vs Zed & Other Tools](crates/winc-agent/COMPARISON.md).

## Download & Install

### 1. Prebuilt Packages

Download the latest `agent-v0.4.4` builds directly, or browse all files on
[GitHub Releases](https://github.com/iwho/Winc/releases/latest):

| Platform | Download |
| --- | --- |
| Windows x64 (portable ZIP) | [Winc-Agent-v0.4.4-windows-x64-portable.zip](https://github.com/iwho/Winc/releases/latest/download/Winc-Agent-v0.4.4-windows-x64-portable.zip) |
| macOS arm64 | [Winc-Agent-v0.4.4-macos-arm64.tar.gz](https://github.com/iwho/Winc/releases/latest/download/Winc-Agent-v0.4.4-macos-arm64.tar.gz) |
| Linux x64 | [Winc-Agent-v0.4.4-linux-x64.tar.gz](https://github.com/iwho/Winc/releases/latest/download/Winc-Agent-v0.4.4-linux-x64.tar.gz) |
| Checksums | [SHA256SUMS](https://github.com/iwho/Winc/releases/latest/download/SHA256SUMS) |

> [!NOTE]
> Fork builds intentionally disable official `winc.si` in-app auto-updates (omitting update channels and Sparkle bundling) so upstream releases never overwrite your Winc Agent build.

### 2. Build from Source

Requires Rust `1.99.1` (`rust-toolchain.toml` selects the toolchain automatically):

```bash
git clone -b winc-agent https://github.com/iwho/Winc.git
cd Winc
cargo build --locked --release -p winc -p winc-pty
cargo run --locked --release -p winc -- <path>  # omit <path> to start with an empty window
cargo run --locked --release -p winc-ade         # standalone Krabo desktop workbench (runs `krabo`)
```

Keep `winc` and `winc-pty` together in `target/release/` so the integrated terminal works (on Windows, fetch ConPTY via `./release/windows/conpty.ps1 -Destination target/release`).

Portable builds store settings and state in a `data` directory beside `winc.exe`, falling back to the user profile directory when absent.

### 3. Prepare Local Agent CLIs

Click the Agent icon in the bottom status bar to open the sidebar, then pick a backend from the header dropdown:

| Backend | Command launched by Winc | Local setup |
| --- | --- | --- |
| Codex | `codex app-server` | Install Codex CLI and run `codex login` (optionally set `agent.executable` in `config.json`) |
| Claude | `claude-agent-acp` | Run `npm install -g @agentclientprotocol/claude-agent-acp` and configure Claude credentials |
| Antigravity | `agy acp` | Install Antigravity CLI, run `agy acp --login`, and ensure `agy` is in `PATH` |

---

## Core Editor Inherited from Upstream Winc

All core editor benchmarks and capabilities below are inherited and regularly synced from [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc).

### Benchmarks

| Measure | Result |
| --- | --- |
| Cold start to first frame | 95 ms |
| Memory with a 100 MB file open | 35 MB |
| Opening a 3.9 GB file with 41 million lines | 154 ms |
| Keystroke to frame | 1.0 ms |
| Frame time while scrolling | 0.6 ms |

Measured on macOS; results vary with hardware and system load.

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
| Remote | SSH remote: edit, search, format, use Git, and open terminals in folders on Linux, macOS and Windows hosts; on Windows, open folders in WSL distributions |
| Plugins | Extensible plugin system for custom commands, themes, languages, and language servers |
| Interface | Built-in light and dark themes, custom themes from JSON files, and a complete interface in English, Simplified Chinese, and Traditional Chinese |
| Modules | Git, the terminal, SSH remote, LSP, and plugins can each be turned off; the start page sets up appearance, theme, language, and modules on first launch |
| Updates | Official `winc.si` auto-updates are disabled in fork builds; download new versions from this repository's Releases |

On touchscreens, tap to press buttons and place the caret, double-tap to select a word, swipe to scroll, drag scrollbars and dividers, and hold for 500 ms to open the context menu. On Windows, the title bar and window edges also respond to touch, with the same snapping as the mouse.

Image, SVG, and PDF previews zoom with Ctrl (⌘ on macOS) and the wheel, a pinch, or Ctrl/⌘ with `+`, `-`, and `0`, keeping the point under the pointer in place. Scroll or drag to pan, and double-click to fit the window again.

### Command Line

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

Start with [AGENTS.md](AGENTS.md) and the
[context map](docs/architecture/context-map.md) when changing or investigating
code with an AI agent. The locator prints bounded `path:line` results, puts
definitions before usages, and ranks tests and generated code last.
The boundary command classifies changed files as owned Agent code, integration
adapters, shared infrastructure, or cross-crate changes.

The interface is written in Rust. Windows come from `winit`, and rendering is done on the CPU by [CPUI](https://github.com/DEEIX-AI/cpui)'s renderer, `cpui-render`. The workspace is split into crates by responsibility:

| Crate | Responsibility |
| --- | --- |
| `winc-ade` | **(Fork addition)** Standalone Krabo desktop executable entry point (`krabo` binary & CLI) |
| `winc-ade-app` | **(Fork addition)** Orca-style floating-island ADE shell, Bot UI, unified search, and review/tools split layout |
| `winc-ade-runtime` | **(Fork addition)** UI-independent ADE runtime: Bot Home & pure-Rust memory engine, persistence (`ade-state.json`), worktree/diff helpers, and `winc-aded` daemon/IPC |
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
| `winc-i18n` | Interface strings (Fluent bundles) |
| `winc-version` | The product version, read from the `VERSION` file |
| `winc-app` | The application: windows, events, and views (including `app/agent` and `view/agent`) |
| `winc` | The executable's entry point, which only calls into `winc-app` |
| `xtask` | Development automation: tests, benchmarks, and packaging |

## Contributing

Contributions toward an **AI-first, human-in-the-loop** coding experience are warmly welcome! To collaborate cleanly with upstream:

- **Agent sidebar, ACP backends, AI review UX, and fork builds**:
  Open issues or submit pull requests against the **`winc-agent`** branch on `iwho/Winc`. Before submitting, verify `fmt`, `clippy -D warnings`, `rustdoc -D warnings`, workspace tests, and the ≤ 1500 lines/file limit.
- **Core editor capabilities and general bugs** (editing, rendering, Git, terminal, SSH, previews unrelated to the Agent sidebar):
  Please contribute upstream to [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc) (following [CONTRIBUTING.md](.github/CONTRIBUTING.md) and [CLA.md](.github/CLA.md)); accepted upstream changes are regularly merged into `winc-agent` via `dev`.

> Looking for pure upstream Winc without an Agent sidebar? Visit [winc.si](https://winc.si/downloads) or [DEEIX-AI/Winc Releases](https://github.com/DEEIX-AI/Winc/releases).

## License

This derivative work is licensed under the [GNU General Public License, version 3](LICENSE) or (at your option) any later version (`GPL-3.0-or-later`). Versions before 0.2.0 were released under the Apache License, Version 2.0. See [NOTICE](NOTICE).
